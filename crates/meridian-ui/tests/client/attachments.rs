use super::agents::ReplyStep;
use super::desktop::Desktop;
use super::{LiveDesktop, live_desktop_with_shell, next_run};
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{RunStatus, TurnItemKind};
use meridian_ui::shell::Shell;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn desktop_attaches_files_to_new_queued_and_steered_messages() {
    use egui::accesskit::Role;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::path::{Path, PathBuf};

    #[derive(Debug)]
    struct FileDrop(PathBuf);

    impl egui::DroppedFile for FileDrop {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            panic!("the desktop must read file drops off the UI thread")
        }
    }

    let source = tempfile::tempdir().unwrap();
    let pdf = source.path().join("Spec – résumé.pdf");
    let remove = source.path().join("remove.txt");
    let rejected = source.path().join("movie.MOV");
    let keyed = source.path().join("keyed.txt");
    let notes = source.path().join("notes.txt");
    let steer = source.path().join("direction.txt");
    let choices = RefCell::new(VecDeque::from([
        vec![pdf.clone(), remove, keyed, rejected, pdf.clone()],
        vec![steer.clone()],
    ]));
    let LiveDesktop {
        _data,
        runtime,
        orchestration,
        server,
        mut replies,
        mut desktop,
        ..
    } = live_desktop_with_shell(
        Shell::default().with_file_picker(Box::new(move || {
            choices.borrow_mut().pop_front().unwrap_or_default()
        })),
        |_| {},
    );
    desktop.click("New thread");
    desktop.click("Attach files");
    desktop
        .window
        .get_by_label("Video attachments are not supported.");
    desktop.click("Remove remove.txt");
    desktop.window.get_by_label("Remove Spec – résumé.pdf");

    desktop.window.get_by_label("Preview keyed.txt").focus();
    desktop.draw();
    desktop.window.key_press(egui::Key::Backspace);
    desktop.draw();
    assert!(desktop.window.query_by_label("Preview keyed.txt").is_none());
    desktop.window.get_by_label("Preview Spec – résumé.pdf");
    assert!(
        desktop
            .window
            .get_by_role(Role::MultilineTextInput)
            .accesskit_node()
            .is_focused()
    );

    desktop.click("Send");
    desktop.wait("local read error", |model| {
        model
            .errors
            .iter()
            .any(|error| error.contains("Could not read"))
    });
    desktop.window.get_by_label("Remove Spec – résumé.pdf");
    assert_eq!(
        runtime
            .block_on(orchestration.list_threads())
            .unwrap()
            .len(),
        2
    );

    let contents = b"%PDF-1.4\n% Meridian attachment fixture\n";
    std::fs::write(&pdf, contents).unwrap();
    desktop.click("Send");
    let first = next_run(&runtime, &mut replies);
    let thread_id = first.thread_id.clone();
    assert!(first.prompt.is_empty());
    assert_eq!(first.attachments.len(), 1);
    let file = &first.attachments[0];
    assert_eq!(file.metadata.media_type, "application/pdf");
    assert_ne!(file.path, pdf);
    std::fs::remove_file(&pdf).unwrap();
    assert_eq!(std::fs::read(&file.path).unwrap(), contents);
    desktop.wait("new attachment thread", |model| {
        model.selected_thread.as_ref() == Some(&thread_id)
            && model.thread.as_ref().is_some_and(|state| {
                state
                    .runs
                    .iter()
                    .any(|run| run.status == RunStatus::Running)
            })
    });
    assert!(
        desktop
            .window
            .query_by_label("Remove Spec – résumé.pdf")
            .is_none()
    );

    std::fs::write(&notes, "original notes").unwrap();
    desktop
        .window
        .input_mut()
        .dropped_files
        .push(Arc::new(FileDrop(notes.clone())));
    desktop.draw();
    desktop.window.get_by_label("Remove notes.txt");
    desktop.click("Queue message");
    desktop.wait("attachment queued", |model| {
        model
            .thread
            .as_ref()
            .is_some_and(|state| state.runs.iter().any(|run| run.status == RunStatus::Queued))
    });
    desktop
        .window
        .get_by_label_contains("Cancel queued message “notes.txt”");
    std::fs::write(&notes, "not the uploaded bytes").unwrap();

    std::fs::write(&steer, "Use the red line").unwrap();
    first
        .steps
        .send(ReplyStep::Text("Reading attachments"))
        .unwrap();
    desktop.wait_for_text("Reading attachments");
    desktop.click("Attach files");
    desktop.click("Steer active turn");
    desktop.wait_for_text("Reading attachments | steered with Use the red line");
    desktop.wait("steered attachment acknowledged", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state.messages.iter().any(|message| {
                message.run_id.as_ref() == Some(&first.run_id)
                    && message
                        .attachments
                        .iter()
                        .any(|file| file.name == "direction.txt")
            })
        })
    });
    first.steps.send(ReplyStep::Finish).unwrap();
    let queued = next_run(&runtime, &mut replies);
    assert_eq!(queued.thread_id, thread_id);
    assert_eq!(
        std::fs::read(&queued.attachments[0].path).unwrap(),
        b"original notes"
    );
    queued.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("queue finished", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state.runs.len() == 3
                && state
                    .runs
                    .iter()
                    .all(|run| run.status == RunStatus::Completed)
        })
    });
    desktop
        .window
        .get_by_role_and_label(Role::Button, "Preview notes.txt");
    desktop
        .window
        .get_by_role_and_label(Role::Button, "Preview direction.txt");
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn desktop_pastes_an_image_into_its_draft_and_sends_png_bytes_to_the_agent() {
    use egui::accesskit::Role;
    use std::sync::mpsc::sync_channel;

    let (repaint, prepared) = sync_channel(3);
    let (thumbnail, thumbnail_ready) = sync_channel(3);
    let LiveDesktop {
        _data,
        runtime,
        server,
        mut replies,
        mut desktop,
        alpha,
        beta,
        ..
    } = live_desktop_with_shell(Shell::default(), move |context| {
        context.set_repaint_observer(move |_| match std::thread::current().name() {
            Some("meridian-clipboard-image" | "meridian-attachment-preview") => {
                let _ = repaint.try_send(());
            }
            Some("meridian-attachment-thumbnail") => {
                let _ = thumbnail.try_send(());
            }
            _ => {}
        });
    });
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("Review this ");
    desktop.window.event(egui::Event::Paste("diagram".into()));
    desktop.draw();
    assert_eq!(
        desktop.window.state().composer_text(),
        Some("Review this diagram")
    );

    let pixels = [
        egui::Color32::from_rgb(0, 12, 255),
        egui::Color32::from_rgba_unmultiplied(255, 0, 0, 128),
    ];
    let image = Arc::new(egui::ColorImage::new([2, 1], pixels.to_vec()));
    desktop.window.event(egui::Event::PasteImage(image.clone()));
    desktop.draw();
    desktop.open("Beta thread", &beta);
    prepared.recv_timeout(Duration::from_secs(60)).unwrap();
    desktop.draw();
    assert!(
        desktop
            .window
            .query_by_label("Remove Pasted image.png")
            .is_none()
    );
    desktop.open("Alpha thread", &alpha);
    desktop.window.get_by_label("Remove Pasted image.png");
    thumbnail_ready
        .recv_timeout(Duration::from_secs(60))
        .unwrap();
    desktop.draw();
    assert_inline_image(&desktop, "Pasted image.png");
    desktop.window.get_by_role(Role::MultilineTextInput).click();
    desktop.draw();
    let portrait = egui::ColorImage::filled([3, 4], egui::Color32::GREEN);
    desktop
        .window
        .event(egui::Event::PasteImage(Arc::new(portrait)));
    desktop.draw();
    prepared.recv_timeout(Duration::from_secs(60)).unwrap();
    desktop.draw();
    thumbnail_ready
        .recv_timeout(Duration::from_secs(60))
        .unwrap();
    desktop.draw();
    let first = assert_inline_image(&desktop, "Pasted image.png");
    let second = assert_inline_image(&desktop, "Pasted image 2.png");
    assert!(
        (first.top() - second.top()).abs() <= 0.5 && first.right() <= second.left(),
        "both previews should share a row without overlap: {first:?} {second:?}"
    );
    desktop.click("Remove Pasted image 2.png");
    desktop.click("Preview Pasted image.png");
    prepared.recv_timeout(Duration::from_secs(60)).unwrap();
    desktop.draw();
    desktop
        .window
        .get_by_role_and_label(Role::Image, "Preview of Pasted image.png, 2 × 1 pixels");
    assert!(desktop.window.query_by_label("Next attachment").is_none());
    desktop.click("Close preview");
    desktop.click("Send");

    let started = next_run(&runtime, &mut replies);
    assert_eq!(started.thread_id, alpha);
    assert_eq!(started.prompt, "Review this diagram");
    let [file] = started.attachments.as_slice() else {
        panic!("expected one pasted image")
    };
    assert_eq!(file.metadata.name, "Pasted image.png");
    assert_eq!(file.metadata.media_type, "image/png");
    let png = std::fs::read(&file.path).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    let mut decoded = [0; 8];
    let info = reader.next_frame(&mut decoded).unwrap();
    assert_eq!((info.width, info.height), (2, 1));
    assert_eq!(decoded, [0, 12, 255, 255, 255, 0, 0, 128]);
    started
        .steps
        .send(ReplyStep::Text("I see the image"))
        .unwrap();
    desktop.wait_for_text("I see the image");
    thumbnail_ready
        .recv_timeout(Duration::from_secs(60))
        .unwrap();
    desktop.draw();
    assert_inline_image(&desktop, "Pasted image.png");
    assert!(desktop.window.query_by_label_contains("tok/s").is_none());

    started.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("completed response in transcript", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state.turn_items.iter().any(|item| {
                item.kind == TurnItemKind::AssistantMessage
                    && item.status == meridian_core::domain::TurnItemStatus::Completed
            })
        })
    });
    desktop.window.get_by_label_contains("tok/s avg");
    assert_inline_image(&desktop, "Pasted image.png");
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

pub(super) fn assert_inline_image(desktop: &Desktop, name: &str) -> egui::Rect {
    let button = desktop
        .window
        .get_by_role_and_label(egui::accesskit::Role::Button, &format!("Preview {name}"))
        .rect();
    let output = desktop.window.output();
    let thumbnails = desktop
        .window
        .ctx
        .tessellate(output.shapes.clone(), output.pixels_per_point);
    assert!(
        thumbnails.iter().any(|shape| {
            let egui::epaint::Primitive::Mesh(mesh) = &shape.primitive else {
                return false;
            };
            let rect = mesh.calc_bounds();
            mesh.texture_id != egui::TextureId::default()
                && rect.width() >= 40.0
                && rect.height() >= 24.0
                && button.contains_rect(rect)
                && shape.clip_rect.expand(0.5).contains_rect(rect)
        }),
        "the inline preview button for {name} must paint the whole thumbnail"
    );
    button
}
