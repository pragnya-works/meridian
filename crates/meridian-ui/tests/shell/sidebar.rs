use super::harness;
use super::support::{now, shell_with_thread, thread};
use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::Thread;
use meridian_ui::client::ClientUpdate;
use meridian_ui::shell::Shell;

#[test]
fn sidebar_offers_project_actions_on_hover_and_toggles_archived_threads() {
    let (mut shell, project, active) = shell_with_thread("Active thread");
    let mut archived = thread(&project.id, "Old experiment", "replay");
    archived.archived_at = Some(now());
    shell.apply(ClientUpdate::Threads(vec![active.clone(), archived]));
    let mut harness = harness(shell);
    harness.run();

    let new_in_project = "New thread in Meridian";
    assert!(harness.query_by_label(new_in_project).is_none());
    harness
        .get_by_role_and_label(Role::Button, "Meridian")
        .hover();
    harness.run();
    harness.get_by_label(new_in_project).click();
    harness.run();
    assert_eq!(harness.state().model.selected_thread, None);
    assert_eq!(
        harness.state().model.selected_project.as_ref(),
        Some(&project.id)
    );

    assert!(harness.query_by_label("Old experiment").is_none());
    harness.get_by_label("Show archived threads").click();
    harness.run();
    harness.get_by_role_and_label(Role::Button, "Old experiment");
    harness.get_by_label("Hide archived threads").click();
    harness.run();
    assert!(harness.query_by_label("Old experiment").is_none());
}

fn usage_event(thread: &Thread, used: u64, window: Option<u64>) -> ClientUpdate {
    use meridian_core::domain::ContextUsage;
    use meridian_core::orchestration::{DomainEvent, DomainEventKind};

    let mut thread = thread.clone();
    thread.context_usage = Some(ContextUsage::new(used, window));
    ClientUpdate::Events(vec![meridian_store::StoredEvent {
        sequence: used as i64,
        event: DomainEvent {
            id: meridian_core::ids::EventId::new(),
            thread_id: thread.id.clone(),
            run_id: None,
            occurred_at: now(),
            kind: DomainEventKind::ThreadUpdated { thread },
        },
    }])
}

fn painted_arc(harness: &Harness<'_, Shell>, color: egui::Color32) -> bool {
    harness.output().shapes.iter().any(|clipped| {
        matches!(&clipped.shape, Shape::Path(path)
            if path.stroke.color == egui::epaint::ColorMode::Solid(color))
    })
}

#[test]
fn context_meter_appears_with_the_first_report_and_follows_each_update() {
    let (shell, _, thread) = shell_with_thread("Context usage");
    let mut harness = harness(shell);
    harness.run();
    assert!(
        harness.query_by_label_contains("context used").is_none(),
        "no meter before the provider reports usage"
    );

    harness
        .state_mut()
        .apply(usage_event(&thread, 106_000, Some(250_000)));
    harness.run();
    let meter = harness
        .get_by_role_and_label(Role::ProgressIndicator, "42% (106K / 250K) context used")
        .rect();
    let send = harness.get_by_role_and_label(Role::Button, "Send").rect();
    assert!(meter.right() <= send.left(), "{meter:?} {send:?}");
    assert!(
        (meter.center().y - send.center().y).abs() < 1.0,
        "the meter shares the action row"
    );
    assert!(painted_arc(&harness, meridian_ui::theme::text_muted()));

    harness
        .state_mut()
        .apply(usage_event(&thread, 225_000, Some(250_000)));
    harness.run();
    harness.get_by_role_and_label(Role::ProgressIndicator, "90% (225K / 250K) context used");
    assert!(harness.query_by_label_contains("42%").is_none());
    assert!(
        painted_arc(&harness, meridian_ui::theme::warning()),
        "a nearly full window warns"
    );

    harness
        .state_mut()
        .apply(ClientUpdate::Threads(vec![thread.clone()]));
    harness.run();
    harness.get_by_role_and_label(Role::ProgressIndicator, "90% (225K / 250K) context used");

    harness
        .state_mut()
        .apply(usage_event(&thread, 31_000, None));
    harness.run();
    harness.get_by_role_and_label(Role::ProgressIndicator, "31K tokens of context used");
}
