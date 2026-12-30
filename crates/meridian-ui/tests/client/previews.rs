use super::agents::ReplyStep;
use super::attachments::assert_inline_image;
use super::desktop::Desktop;
use super::{LiveDesktop, live_desktop_with_shell, next_run};
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::RunStatus;
use meridian_ui::shell::Shell;
use std::time::Duration;

#[test]
fn desktop_previews_draft_and_saved_attachment_carousels() {
    use egui::accesskit::Role;
    use std::sync::mpsc::sync_channel;

    let files = tempfile::tempdir().unwrap();
    let diagram = files.path().join("diagram.png");
    let notes = files.path().join("notes.txt");
    let image = image::RgbaImage::from_pixel(3, 2, image::Rgba([101, 31, 202, 255]));
    image.save(&diagram).unwrap();
    std::fs::write(&notes, "Check the purple diagram.").unwrap();
    let selection = vec![diagram.clone(), notes.clone()];
    let (repaint, loaded) = sync_channel(4);
    let (thumbnail, thumbnail_ready) = sync_channel(4);
    let LiveDesktop {
        _data,
        runtime,
        server,
        mut replies,
        mut desktop,
        alpha,
        ..
    } = live_desktop_with_shell(
        Shell::default().with_file_picker(Box::new(move || selection.clone())),
        move |context| {
            context.set_repaint_observer(move |_| match std::thread::current().name() {
                Some("meridian-attachment-preview") => {
                    let _ = repaint.try_send(());
                }
                Some("meridian-attachment-thumbnail") => {
                    let _ = thumbnail.try_send(());
                }
                _ => {}
            })
        },
    );
    let await_preview = |desktop: &mut Desktop| {
        loaded.recv_timeout(Duration::from_secs(60)).unwrap();
        desktop.draw();
    };
    desktop.open("Alpha thread", &alpha);
    desktop.click("Attach files");
    thumbnail_ready
        .recv_timeout(Duration::from_secs(60))
        .unwrap();
    desktop.draw();
    let tile = assert_inline_image(&desktop, "diagram.png");
    let card = desktop.window.get_by_label("Preview notes.txt").rect();
    let editor = desktop.window.get_by_role(Role::MultilineTextInput).rect();
    assert!(
        tile.bottom() <= editor.top() && card.bottom() <= editor.top(),
        "draft attachments sit above the message text: {tile:?} {card:?} {editor:?}"
    );
    assert_eq!(
        tile.height(),
        card.height(),
        "image and file tiles share a row height"
    );
    thumbnail_ready
        .recv_timeout(Duration::from_secs(60))
        .unwrap();
    desktop.draw();
    desktop.click("Preview diagram.png");
    await_preview(&mut desktop);
    desktop.window.get_by_label("1 of 2");
    desktop
        .window
        .get_by_label("Preview of diagram.png, 3 × 2 pixels");
    assert!(
        desktop
            .window
            .get_by_label("Previous attachment")
            .accesskit_node()
            .is_disabled()
    );

    desktop.window.key_press(egui::Key::ArrowRight);
    desktop.draw();
    await_preview(&mut desktop);
    desktop.window.get_by_label("2 of 2");
    desktop.window.get_by_label("Check the purple diagram.");
    assert!(
        desktop
            .window
            .get_by_label("Next attachment")
            .accesskit_node()
            .is_disabled()
    );
    desktop.window.key_press(egui::Key::Escape);
    desktop.draw();
    assert!(desktop.window.query_by_label("Close preview").is_none());
    desktop.window.get_by_label("Remove diagram.png");
    desktop.click("Send");
    let sent = next_run(&runtime, &mut replies);
    assert_eq!(sent.attachments.len(), 2);
    std::fs::remove_file(&diagram).unwrap();
    std::fs::remove_file(&notes).unwrap();
    sent.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("saved attachment gallery", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state
                .runs
                .iter()
                .any(|run| run.status == RunStatus::Completed)
        })
    });
    thumbnail_ready
        .recv_timeout(Duration::from_secs(60))
        .unwrap();
    desktop.draw();
    assert_inline_image(&desktop, "diagram.png");
    desktop.click("Preview notes.txt");
    await_preview(&mut desktop);
    desktop.window.get_by_label("2 of 2");
    desktop.window.get_by_label("Check the purple diagram.");
    desktop.click("Previous attachment");
    await_preview(&mut desktop);
    desktop
        .window
        .get_by_role_and_label(Role::Image, "Preview of diagram.png, 3 × 2 pixels");
    desktop.click("Close preview");
    assert!(desktop.window.query_by_label("Close preview").is_none());
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn desktop_renders_pdf_pages_and_file_details_in_the_same_carousel() {
    use egui::accesskit::Role;
    use std::sync::mpsc::sync_channel;

    let files = tempfile::tempdir().unwrap();
    let pdf = files.path().join("sample.pdf");
    let binary = files.path().join("fixture.bin");
    std::fs::write(&pdf, meridian_testkit::two_page_pdf()).unwrap();
    std::fs::write(&binary, [0, 1, 2, 255]).unwrap();
    let selection = vec![pdf.clone(), binary];
    let (repaint, loaded) = sync_channel(4);
    let LiveDesktop {
        _data,
        runtime,
        server,
        mut replies,
        mut desktop,
        alpha,
        ..
    } = live_desktop_with_shell(
        Shell::default().with_file_picker(Box::new(move || selection.clone())),
        move |context| {
            context.set_repaint_observer(move |_| {
                if std::thread::current().name() == Some("meridian-attachment-preview") {
                    let _ = repaint.try_send(());
                }
            })
        },
    );
    let await_preview = |desktop: &mut Desktop, label: &str| {
        loaded.recv_timeout(Duration::from_secs(60)).unwrap();
        desktop.draw();
        desktop.window.get_by_role_and_label(Role::Image, label);
    };
    desktop.open("Alpha thread", &alpha);
    desktop.click("Attach files");
    desktop.click("Preview sample.pdf");
    await_preview(&mut desktop, "Page 1 of 2: sample.pdf");
    desktop.window.get_by_label("1 of 2");
    desktop.click("Fit width");
    desktop.window.get_by_label("Fit page");
    desktop.click("Fit page");
    desktop.click("Next page");
    await_preview(&mut desktop, "Page 2 of 2: sample.pdf");
    assert!(
        desktop
            .window
            .get_by_label("Next page")
            .accesskit_node()
            .is_disabled()
    );
    desktop.click("Next attachment");
    loaded.recv_timeout(Duration::from_secs(60)).unwrap();
    desktop.draw();
    desktop.window.get_by_label("BIN file · 4 bytes");
    desktop.window.get_by_label("Save a copy");
    assert!(desktop.window.query_by_label("Next page").is_none());
    desktop.click("Previous attachment");
    await_preview(&mut desktop, "Page 1 of 2: sample.pdf");
    desktop.click("Close preview");
    desktop.click("Send");
    let sent = next_run(&runtime, &mut replies);
    assert_eq!(sent.attachments.len(), 2);
    std::fs::remove_file(&pdf).unwrap();
    sent.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("saved PDF preview", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state
                .runs
                .iter()
                .any(|run| run.status == RunStatus::Completed)
        })
    });
    desktop.click("Preview sample.pdf");
    await_preview(&mut desktop, "Page 1 of 2: sample.pdf");
    desktop.click("Next page");
    await_preview(&mut desktop, "Page 2 of 2: sample.pdf");
    desktop.window.key_press(egui::Key::Escape);
    desktop.draw();
    assert!(desktop.window.query_by_label("Close preview").is_none());
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}
