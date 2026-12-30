use super::fork_details::{EDIT, branch_of};
use super::forks::Stage;
use super::steps;
use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::Attachment;
use meridian_ui::client::ClientUpdate;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

fn with_attachment(url: &str) -> Stage {
    Stage::with(|shell, _| {
        let taken = std::mem::take(shell);
        *shell = taken.with_attachment_server(url, "token".into());
        let state = shell.model.thread.as_mut().unwrap();
        for message in &mut state.messages {
            message.attachments = vec![Attachment {
                name: "a.txt".into(),
                media_type: "text/plain".into(),
                size: 3,
                sha256: String::new(),
            }];
        }
    })
}

fn silent_request(listener: &TcpListener) -> BufReader<TcpStream> {
    let (arrived, stream) = mpsc::channel();
    let listener = listener.try_clone().unwrap();
    std::thread::spawn(move || arrived.send(listener.accept().unwrap().0));
    let stream = stream.recv_timeout(WAIT).expect("nothing was fetched");
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap() > 2 {
        line.clear();
    }
    reader
}

fn assert_hung_up(mut request: BufReader<TcpStream>) {
    let read = request.read(&mut [0; 1]);
    assert!(matches!(read, Ok(0)), "still fetching: {read:?}");
}

#[test]
fn an_abandoned_edit_stops_fetching_its_attachments() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut stage = with_attachment(&url);

    stage.click_last(EDIT);
    let (fork_id, _) = stage.forks().remove(0);
    let request = silent_request(&listener);
    stage.apply(ClientUpdate::ThreadForked {
        fork_id,
        result: Err("no".into()),
    });
    assert_hung_up(request);

    stage.click_last(EDIT);
    let (fork_id, _) = stage.forks().remove(0);
    let request = silent_request(&listener);
    let fork = branch_of(&stage.thread, &fork_id, "The branch");
    stage.open_new_branch(fork, fork_id);
    stage
        .window
        .get_by_role_and_label(Role::ProgressIndicator, "Preparing attachments…");
    drop(stage);
    assert_hung_up(request);
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        panic!("files are read off the UI thread")
    }
}

#[test]
fn a_file_dropped_as_the_attachments_arrive_is_kept_and_one_before_that_is_refused_aloud() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("dropped.txt");
    std::fs::write(&path, "new").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut stage = with_attachment(&url);
    let drop_file = |stage: &mut Stage| {
        let dropped = Arc::new(Dropped(path.clone()));
        stage.window.input_mut().dropped_files.push(dropped);
        stage.window.step();
    };

    stage.click_last(EDIT);
    let (fork_id, _) = stage.forks().remove(0);
    let mut request = silent_request(&listener);
    let fork = branch_of(&stage.thread, &fork_id, "The branch");
    stage.open_new_branch(fork, fork_id);
    drop_file(&mut stage);
    steps(&mut stage.window, 5);
    let refused = "attachments were still coming back";
    stage.window.get_by_label_contains(refused);
    assert!(
        stage
            .window
            .query_by_label_contains("dropped.txt")
            .is_none()
    );

    answer_attachment(&mut stage, &mut request, true);
    drop_file(&mut stage);
    steps(&mut stage.window, 5);
    for name in ["a.txt", "dropped.txt"] {
        let shown = stage.window.query_all_by_label_contains(name).count();
        assert!(shown > 0, "{name}");
    }
    assert!(stage.window.query_by_label_contains(refused).is_none());
}

fn answer_attachment(stage: &mut Stage, request: &mut BufReader<TcpStream>, success: bool) {
    let (arrived, arrival) = mpsc::channel();
    let ui_thread = std::thread::current().id();
    stage.window.ctx.set_request_repaint_callback(move |_| {
        if std::thread::current().id() != ui_thread {
            let _ = arrived.send(());
        }
    });
    let answer = if success {
        "HTTP/1.1 200 OK\r\ncontent-length: 3\r\nconnection: close\r\n\r\nabc"
    } else {
        "HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
    };
    request.get_mut().write_all(answer.as_bytes()).unwrap();
    arrival.recv_timeout(WAIT).expect("the file never arrived");
}

#[test]
fn undo_preserves_a_replacement_attachment_and_clears_an_unchanged_failed_reopen() {
    use super::rewind::{carry_out, choose, server_rewinds};
    use meridian_core::orchestration::OrchestrationCommand;
    for success in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let mut stage = with_attachment(&url);
        let second = stage.runs[1].clone();
        choose(&mut stage, "Rewind conversation");
        server_rewinds(&mut stage, &second);
        let mut request = silent_request(&listener);
        answer_attachment(&mut stage, &mut request, success);
        steps(&mut stage.window, 5);
        let folder = tempfile::tempdir().unwrap();
        if success {
            stage.click_last("Remove a.txt");
            assert!(
                stage
                    .window
                    .query_by_label_contains("Remove a.txt")
                    .is_none()
            );
            let path = folder.path().join("replacement.txt");
            std::fs::write(&path, "mine").unwrap();
            stage
                .window
                .input_mut()
                .dropped_files
                .push(Arc::new(Dropped(path)));
            steps(&mut stage.window, 5);
            stage.window.get_by_label_contains("Remove replacement.txt");
        } else {
            stage
                .window
                .get_by_label_contains("Couldn’t bring the attachments along");
        }
        stage.click_last("Undo rewind");
        let rewind_id = stage
            .window
            .state()
            .model
            .thread
            .as_ref()
            .unwrap()
            .thread
            .as_ref()
            .unwrap()
            .rewind
            .as_ref()
            .unwrap()
            .id
            .clone();
        let command = OrchestrationCommand::ThreadRewindUndo {
            command_id: meridian_core::ids::CommandId::new(),
            thread_id: stage.thread.id.clone(),
            rewind_id,
        };
        carry_out(&mut stage, command);
        if success {
            stage.window.get_by_label_contains("Remove replacement.txt");
            assert!(
                stage
                    .window
                    .query_by_label_contains("Remove a.txt")
                    .is_none()
            );
        } else {
            assert_eq!(stage.window.state().composer_text().unwrap_or_default(), "");
        }
    }
}
