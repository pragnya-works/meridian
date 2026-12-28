use super::forks::{Stage, turn};
use super::steps;
use super::support::{shell_with_thread, thread};
use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{
    Attachment, ForkOrigin, Run, RunStatus, Thread, TurnItem, TurnItemKind,
};
use meridian_core::ids::{ThreadId, TurnItemId};
use meridian_ui::client::ClientUpdate;
use std::io::{BufRead, BufReader, Read};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::Duration;

const BRANCH: &str = "Branch in new thread";
const EDIT: &str = "Edit in a branch";
const WAIT: Duration = Duration::from_secs(10);

fn count(stage: &Stage, label: &str) -> usize {
    stage.window.query_all_by_label(label).count()
}

fn follow_first_reply(stage: &mut Stage, kind: TurnItemKind) {
    let state = stage.window.state_mut().model.thread.as_mut().unwrap();
    let reply = state
        .turn_items
        .iter()
        .position(|item| item.kind == TurnItemKind::AssistantMessage)
        .unwrap();
    let mut item: TurnItem = state.turn_items[reply].clone();
    item.id = TurnItemId::new();
    item.kind = kind;
    item.text = Some("afterwards".into());
    item.payload = None;
    state.turn_items.insert(reply + 1, item);
    steps(&mut stage.window, 5);
}

#[test]
fn a_turn_keeps_its_branch_button_whatever_follows_its_reply() {
    for kind in [
        TurnItemKind::Notification,
        TurnItemKind::Error,
        TurnItemKind::ToolCall,
        TurnItemKind::CommandOutput,
        TurnItemKind::Reasoning,
        TurnItemKind::Plan,
        TurnItemKind::ProposedPlan,
    ] {
        let mut stage = Stage::new();
        follow_first_reply(&mut stage, kind.clone());
        assert_eq!(count(&stage, BRANCH), 2, "{kind:?}");
    }
}

#[test]
fn a_reply_followed_by_work_makes_room_for_branching_only_once_the_turn_ends() {
    let long = "i".repeat(900);
    let width = |status: RunStatus| {
        let mut stage = Stage::with(|shell, _| {
            let state = shell.model.thread.as_mut().unwrap();
            state.runs[0].status = status;
            let reply = state
                .turn_items
                .iter_mut()
                .find(|item| item.kind == TurnItemKind::AssistantMessage);
            reply.unwrap().text = Some(long.clone());
        });
        stage.window.set_size(egui::vec2(720.0, 820.0));
        follow_first_reply(&mut stage, TurnItemKind::ToolCall);
        let offered = count(&stage, BRANCH);
        let reply = stage.window.get_by_label_contains("iiiiiiii");
        (offered, reply.rect().width())
    };
    let (running_offers, running) = width(RunStatus::Running);
    let (finished_offers, finished) = width(RunStatus::Completed);
    assert_eq!((running_offers, finished_offers), (1, 2));
    assert!(running > finished + 20.0, "{running} {finished}");
}

#[test]
fn a_turn_that_ends_in_work_branches_from_beside_copy() {
    let mut stage = Stage::new();
    follow_first_reply(&mut stage, TurnItemKind::ToolCall);
    let top = |label: &str| {
        let rects = stage.window.query_all_by_label(label);
        rects.map(|node| node.rect()).next().unwrap()
    };
    let (copy, branch) = (top("Copy response"), top(BRANCH));
    assert_eq!(copy.center().y, branch.center().y);
    assert!(branch.right() <= copy.left(), "{branch:?} {copy:?}");
    stage
        .window
        .query_all_by_label(BRANCH)
        .next()
        .unwrap()
        .click();
    steps(&mut stage.window, 5);
    let (_, point) = stage.forks().remove(0);
    assert_eq!(point, stage.after(0));
}

#[test]
fn a_steered_message_is_part_of_the_turn_it_joined() {
    let stage = Stage::with(|shell, _| {
        let state = shell.model.thread.as_mut().unwrap();
        turn(state, "also this", None);
        let joined = state.runs[1].id.clone();
        let steered = state.runs.last_mut().unwrap();
        steered.status = RunStatus::Completed;
        steered
            .metadata
            .insert(Run::STEERED_INTO.into(), joined.to_string().into());
        let message = state.turn_items.last_mut().unwrap();
        assert_eq!(message.kind, TurnItemKind::UserMessage);
        message.run_id = Some(joined);
        let reply = state
            .turn_items
            .iter()
            .rev()
            .find(|item| item.kind == TurnItemKind::AssistantMessage)
            .cloned()
            .unwrap();
        let mut later = reply;
        later.id = TurnItemId::new();
        later.text = Some("and that too".into());
        state.turn_items.push(later);
    });
    stage.window.get_by_label("also this");
    assert_eq!(count(&stage, EDIT), 2, "not on the steered message");
    assert_eq!(
        count(&stage, BRANCH),
        2,
        "one for the turn that was steered"
    );
}

#[test]
fn the_palette_offers_no_second_branch_while_one_is_being_made() {
    let mut stage = Stage::new();
    let offered = |stage: &mut Stage| {
        stage.window.key_press_modifiers(Modifiers::COMMAND, Key::K);
        steps(&mut stage.window, 5);
        let offered = stage.window.query_by_label("Branch thread").is_some();
        stage.window.key_press(Key::Escape);
        steps(&mut stage.window, 5);
        offered
    };
    assert!(offered(&mut stage));
    stage.click_last(BRANCH);
    let (fork_id, _) = stage.forks().remove(0);
    assert!(!offered(&mut stage));
    stage.apply(ClientUpdate::ThreadForked {
        fork_id,
        result: Err("no".into()),
    });
    assert!(offered(&mut stage));
}

fn branch_of(original: &Thread, fork_id: &ThreadId, title: &str) -> Thread {
    let mut fork = thread(&original.project_id, title, "replay");
    fork.id = fork_id.clone();
    fork.forked_from = Some(ForkOrigin {
        thread_id: original.id.clone(),
        run_id: None,
        title: "Old name".into(),
        own_worktree: false,
    });
    fork
}

fn wait(stage: &mut Stage, seconds: f64) {
    let time = stage.window.ctx.input(|input| input.time);
    stage.window.input_mut().time = Some(time + seconds);
    stage.window.step();
    steps(&mut stage.window, 5);
}

#[test]
fn a_branch_nobody_answers_for_does_not_block_the_next_one() {
    let mut stage = Stage::new();
    stage.click_last(EDIT);
    let (lost, _) = stage.forks().remove(0);
    let said = "did not answer while branching";
    wait(&mut stage, 20.0);
    assert!(stage.window.query_by_label_contains(said).is_none());
    stage.click_last(BRANCH);
    assert!(stage.forks().is_empty(), "it may still answer");
    wait(&mut stage, 10.0);
    stage.window.get_by_label_contains(said);

    stage.apply(ClientUpdate::ThreadForked {
        fork_id: lost.clone(),
        result: Ok(()),
    });
    assert_eq!(stage.selected(), Some(stage.thread.id.clone()), "too late");
    stage.click_last(BRANCH);
    let (fork_id, _) = stage.forks().remove(0);
    let fork = branch_of(&stage.thread, &fork_id, "Second try");
    stage.open_new_branch(fork, fork_id.clone());
    assert_eq!(stage.selected(), Some(fork_id));
    assert_eq!(stage.window.state().composer_text(), Some(""));
    let late = branch_of(&stage.thread, &lost, "Made after all");
    stage.show(late);
    assert_eq!(stage.window.state().composer_text(), Some("two"));
}

#[test]
fn an_archived_branch_still_says_where_it_came_from() {
    let (mut shell, _, original) = shell_with_thread("Original");
    let mut fork = branch_of(&original, &ThreadId::new(), "The branch");
    fork.archived_at = Some(super::support::now());
    shell.apply(ClientUpdate::Threads(vec![original, fork]));
    let mut window = super::harness(shell);
    steps(&mut window, 5);
    window.get_by_label("Show archived threads").click();
    steps(&mut window, 5);
    window
        .get_by_role_and_label(Role::Button, "The branch")
        .hover();
    for _ in 0..3 {
        window.run();
    }
    window.get_by_label_contains("Branched from Original\nDeleted automatically");
}

#[test]
fn the_sidebar_names_the_original_as_it_is_called_now() {
    for (renamed, expected) in [
        (Some("New name"), "Branched from New name"),
        (None, "Branched from Old name"),
    ] {
        let (mut shell, _, mut original) = shell_with_thread("Old name");
        let mut threads = vec![branch_of(&original, &ThreadId::new(), "The branch")];
        if let Some(title) = renamed {
            original.title = title.into();
            threads.push(original);
        }
        shell.apply(ClientUpdate::Threads(threads));
        let mut window = super::harness(shell);
        steps(&mut window, 5);
        window
            .query_all_by_label("The branch")
            .next()
            .unwrap()
            .hover();
        for _ in 0..3 {
            window.run();
        }
        window.get_by_label(expected);
    }
}

#[test]
fn an_edited_message_whose_branch_answer_was_lost_waits_in_the_branch() {
    let mut stage = Stage::new();
    stage.click_last(EDIT);
    let (fork_id, _) = stage.forks().remove(0);
    stage.apply(ClientUpdate::Disconnected);
    stage.apply(ClientUpdate::Connected);
    assert_eq!(stage.window.state().composer_text(), Some(""));
    let fork = branch_of(&stage.thread, &fork_id, "The branch");
    stage.apply(ClientUpdate::Threads(vec![
        stage.thread.clone(),
        fork.clone(),
    ]));
    stage.show(fork);
    assert_eq!(stage.window.state().composer_text(), Some("two"));
}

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
