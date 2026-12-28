use super::*;
use crate::preview::ReopenedFiles;
use tokio::sync::oneshot;

struct Message {
    draft: Draft,
    send: mpsc::SyncSender<ReopenedFiles>,
    _cancelled: oneshot::Receiver<()>,
}

impl Message {
    fn being_edited() -> Self {
        let (send, files) = mpsc::sync_channel(1);
        let (_cancel_on_drop, _cancelled) = oneshot::channel();
        let reopening = Reopening {
            files,
            _cancel_on_drop,
        };
        Self {
            draft: Draft::reopened("again".into(), Some(reopening)),
            send,
            _cancelled,
        }
    }

    fn files_arrive(&mut self, files: &[(&str, &str)]) {
        let hold = ImageJobs::default().hold();
        let files = files.iter();
        let held = files.map(|(name, text)| hold((*name).into(), text.as_bytes().to_vec()));
        self.send.send(held.collect()).unwrap();
        self.draft.finish_reopening();
    }
}

fn names(draft: &Draft) -> Vec<&str> {
    draft.files.iter().map(SelectedAttachment::name).collect()
}

#[test]
fn a_file_picked_while_the_same_one_comes_back_is_attached_once() {
    let folder = tempfile::tempdir().unwrap();
    let pick = |name: &str, text: &str| {
        let path = folder.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    };
    let mut message = Message::being_edited();
    message
        .draft
        .add_files(vec![pick("same.txt", "same"), pick("other.txt", "new")]);
    message
        .draft
        .add_files(vec![pick("changed.txt", "12"), pick("longer.txt", "abc")]);
    message.files_arrive(&[
        ("first.txt", "first"),
        ("same.txt", "same"),
        ("changed.txt", "21"),
        ("longer.txt", "a"),
        ("twin.txt", "same"),
    ]);
    let draft = &message.draft;
    let returned = ["first.txt", "changed.txt", "longer.txt", "twin.txt"];
    let picked = ["same.txt", "other.txt", "changed.txt", "longer.txt"];
    assert_eq!(names(draft), [returned, picked].concat());
    assert!(matches!(draft.files[4], SelectedAttachment::File { .. }));
    assert_eq!(draft.preparing(), None);
}

#[test]
fn a_picked_file_that_is_gone_does_not_cost_the_one_that_comes_back() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a.txt");
    std::fs::write(&path, "a").unwrap();
    let mut message = Message::being_edited();
    message.draft.add_files(vec![path.clone()]);
    std::fs::remove_file(path).unwrap();
    message.files_arrive(&[("a.txt", "a")]);
    assert_eq!(names(&message.draft), ["a.txt", "a.txt"]);
}
