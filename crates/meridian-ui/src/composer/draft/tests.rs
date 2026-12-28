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
fn nothing_is_added_while_the_files_of_a_message_come_back() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a.txt");
    std::fs::write(&path, "a").unwrap();
    let mut message = Message::being_edited();
    let picked = || vec![path.clone()];
    message.draft.add_files(picked());
    assert_eq!(message.draft.error.as_deref(), Some(STILL_REOPENING));
    message.draft.error = None;
    let image = Arc::new(egui::ColorImage::filled([1, 1], egui::Color32::RED));
    let (jobs, context) = (ImageJobs::default(), egui::Context::default());
    let source = ImageSource::Event(image);
    message.draft.start_image(source, &jobs, &context);
    assert_eq!(message.draft.error.as_deref(), Some(STILL_REOPENING));
    assert!(message.draft.files.is_empty() && message.draft.preparing_image.is_none());

    message.files_arrive(&[("a.txt", "a"), ("a.txt", "a"), ("b.txt", "b")]);
    assert_eq!(names(&message.draft), ["a.txt", "a.txt", "b.txt"]);
    let said = message.draft.error.as_deref();
    assert_eq!(said, Some(STILL_REOPENING), "it does not go unnoticed");
    message.draft.add_files(picked());
    assert_eq!(message.draft.error, None);
    assert_eq!(names(&message.draft), ["a.txt", "a.txt", "b.txt", "a.txt"]);
    let added = &message.draft.files[3];
    assert!(matches!(added, SelectedAttachment::File { path: added, .. } if *added == path));
}
