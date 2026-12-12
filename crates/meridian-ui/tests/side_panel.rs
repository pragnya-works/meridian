//! Where the composer sits when the thread's side panel is open: under the
//! transcript while that column is wide enough, else across the whole width.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

mod support;
use support::shell_with_thread;

#[test]
fn the_composer_keeps_to_the_transcript_column_only_when_it_fits() {
    let (shell, _, _) = shell_with_thread("Layout");
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1520.0, 900.0))
        .build_ui_state(|ui, shell| shell.ui(ui), shell);
    harness.run_steps(6);
    harness
        .get_by_role_and_label(Role::Button, "Changed files")
        .click();
    harness.run_steps(12);

    let panel = harness.get_by_label("Close file viewer").rect();
    let send = harness.get_by_label("Send").rect();
    assert!(
        send.right() < panel.left() - 200.0,
        "the composer must stay left of the side panel: send {send:?}, close {panel:?}"
    );

    harness.set_size(egui::vec2(860.0, 560.0));
    harness.run_steps(12);
    let panel = harness.get_by_label("Close file viewer").rect();
    let send = harness.get_by_label("Send").rect();
    assert!(
        send.right() > panel.right() - 80.0 && send.right() <= 860.0,
        "a narrow window gives the composer its full width: send {send:?}, close {panel:?}"
    );
}

#[test]
fn an_empty_changes_panel_centres_its_title_and_leaves_its_sentence_unspaced() {
    let (shell, _, _) = shell_with_thread("Empty changes");
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .build_ui_state(|ui, shell| shell.ui(ui), shell);
    harness.run_steps(6);
    harness
        .get_by_role_and_label(Role::Button, "Changed files")
        .click();
    harness.run_steps(12);
    let close = harness.get_by_label("Close file viewer").rect();

    let text = |wanted: &str| {
        harness
            .output()
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text.starts_with(wanted) => {
                    Some(text.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{wanted} was not painted"))
    };
    let title = text("Changes").visual_bounding_rect();
    assert!(
        (title.center().y - close.center().y).abs() <= 2.0,
        "title {title:?} must sit level with close {close:?}"
    );
    assert!(!text("Files will appear here").galley.job.justify);
}
