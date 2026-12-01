use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{Checkpoint, CheckpointFile, CheckpointStatus, ThreadState};
use meridian_core::ids::{CheckpointId, RunId, ThreadId};
use meridian_ui::timeline::{self, TimelineContext};

#[test]
fn timeline_shows_file_changes_and_failures_but_not_empty_checkpoints() {
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let thread_id = ThreadId::new();
    let checkpoint = |ordinal| Checkpoint {
        id: CheckpointId::new(),
        thread_id: thread_id.clone(),
        run_id: RunId::new(),
        ordinal,
        status: CheckpointStatus::Completed,
        commit_id: Some("head".to_owned()),
        parent_commit_id: Some("head".to_owned()),
        files: vec![],
        diff: Some(String::new()),
        error: None,
        created_at: now,
    };
    let mut state = ThreadState {
        checkpoints: vec![checkpoint(1)],
        ..ThreadState::default()
    };
    let mut toggled = Default::default();
    let mut markdown = Default::default();
    let mut commands = Vec::new();
    let mut styled = false;
    let mut harness = Harness::builder()
        .with_wait_for_pending_images(false)
        .build_state(
            move |ctx, state| {
                if !styled {
                    meridian_ui::theme::install(ctx);
                    styled = true;
                    ctx.request_discard("fonts become active on the next pass");
                    return;
                }
                egui::CentralPanel::default().show(ctx, |ui| {
                    timeline::show(
                        ui,
                        state,
                        &mut TimelineContext {
                            toggled: &mut toggled,
                            markdown: &mut markdown,
                            commands: &mut commands,
                            now,
                        },
                    );
                });
            },
            state.clone(),
        );
    assert!(harness.query_by_role(Role::Button).is_none());

    let mut changed = checkpoint(2);
    changed.commit_id = Some("new-head".to_owned());
    // Binary and mode-only changes have no line additions or deletions.
    changed.files.push(CheckpointFile {
        path: "logo.png".to_owned(),
        added_lines: 0,
        removed_lines: 0,
    });
    changed.diff = Some("Binary files a/logo.png and b/logo.png differ".to_owned());
    let mut failed = checkpoint(3);
    failed.status = CheckpointStatus::Failed;
    failed.error = Some("Git could not read the workspace".to_owned());
    state.checkpoints.extend([changed, failed]);
    *harness.state_mut() = state;
    harness.run();

    assert_eq!(harness.query_all_by_role(Role::Button).count(), 2);
    assert!(harness.query_by_label_contains("Binary files").is_none());
    harness
        .get_by_role_and_label(Role::Button, "1 file changed")
        .click();
    harness.run();
    harness.get_by_label_contains("Binary files");

    harness
        .get_by_role_and_label(Role::Button, "File changes unavailable")
        .click();
    harness.run();
    harness.get_by_label("Git could not read the workspace");
}
