use super::window::harness;
use super::{busy_shell, events, message, now, run};
use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{RunStatus, Thread, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{MessageId, TurnItemId};
use meridian_core::orchestration::DomainEventKind;
use meridian_ui::shell::Shell;

fn passes(harness: &Harness<'_, Shell>) -> usize {
    harness.output().platform_output.num_completed_passes
}

fn pass_counts(harness: &mut Harness<'_, Shell>, frames: usize) -> Vec<usize> {
    (0..frames)
        .map(|_| {
            harness.step();
            passes(harness)
        })
        .collect()
}

pub(super) fn queue_one(harness: &mut Harness<'_, Shell>, thread: &Thread, text: &str) {
    let id = MessageId::new();
    events(
        harness,
        vec![
            DomainEventKind::MessageUpdated {
                message: message(thread, id.clone(), text),
            },
            DomainEventKind::RunUpdated {
                run: run(thread, 9, RunStatus::Queued, Some(id)),
            },
        ],
    );
}

pub(super) fn painted_top(harness: &Harness<'_, Shell>, text: &str) -> Option<f32> {
    harness
        .output()
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Text(shape) if shape.galley.job.text == text => {
                Some(shape.visual_bounding_rect().top())
            }
            _ => None,
        })
}

#[test]
fn a_busy_thread_that_is_not_changing_draws_every_frame_in_one_pass() {
    let (shell, _) = busy_shell(&["first", "second"]);
    let mut harness = harness(shell);
    let counts = pass_counts(&mut harness, 90);
    assert!(
        counts.iter().all(|&count| count == 1),
        "steady frames took extra passes: {counts:?}"
    );
}

#[test]
fn a_queue_change_costs_one_extra_pass_on_one_frame() {
    let (shell, thread) = busy_shell(&[]);
    let mut harness = harness(shell);
    queue_one(&mut harness, &thread, "later");
    let counts = pass_counts(&mut harness, 30);
    assert_eq!(
        counts.iter().filter(|&&count| count > 1).count(),
        1,
        "{counts:?}"
    );
    assert!(counts.iter().all(|&count| count <= 2), "{counts:?}");
}

#[test]
fn typing_within_a_line_never_costs_an_extra_pass() {
    let (shell, _) = busy_shell(&["queued"]);
    let mut harness = harness(shell);
    harness.get_by_role(Role::MultilineTextInput).click();
    harness.run_steps(3);
    let mut counts = vec![];
    for letter in "short message".chars() {
        harness
            .get_by_role(Role::MultilineTextInput)
            .type_text(&letter.to_string());
        counts.extend(pass_counts(&mut harness, 1));
    }
    assert!(counts.iter().all(|&count| count == 1), "{counts:?}");
}

#[test]
fn the_plan_dock_glides_without_extra_passes() {
    let (shell, thread) = busy_shell(&[]);
    let mut harness = harness(shell);
    let active = harness.state().model.thread.as_ref().unwrap().runs[0].clone();
    events(
        &mut harness,
        vec![DomainEventKind::TurnItemUpdated {
            item: TurnItem {
                id: TurnItemId::new(),
                thread_id: thread.id.clone(),
                run_id: Some(active.id.clone()),
                parent_item_id: None,
                ordinal: 100,
                kind: TurnItemKind::Plan,
                status: TurnItemStatus::Streaming,
                title: None,
                text: None,
                payload: Some(serde_json::json!({
                    "entries": [
                        {"content": "Step 1", "status": "in_progress"},
                        {"content": "Step 2", "status": "pending"},
                    ]
                })),
                created_at: now(),
                updated_at: now(),
            },
        }],
    );
    let mut counts = pass_counts(&mut harness, 40);
    harness.get_by_label_contains("plan details").click();
    counts.extend(pass_counts(&mut harness, 30));
    harness.get_by_label_contains("plan details").click();
    counts.extend(pass_counts(&mut harness, 30));
    assert!(counts.iter().all(|&count| count == 1), "{counts:?}");
}
