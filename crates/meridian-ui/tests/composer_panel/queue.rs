use super::window::harness;
use super::{assert_steady, busy_shell, events, message, now, placement, record, run, submitted};
use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::RunStatus;
use meridian_core::ids::MessageId;
use meridian_core::orchestration::DomainEventKind;
use meridian_ui::client::ClientCommand;

#[test]
fn queueing_a_follow_up_grows_the_panel_on_the_frame_it_changes() {
    let (shell, thread) = busy_shell(&[]);
    let mut harness = harness(shell);
    let composer = harness.get_by_role(Role::MultilineTextInput);
    composer.click();
    composer.type_text("what next");
    harness.run_steps(3);
    let settled = placement(&harness);

    harness.key_press(egui::Key::Enter);
    let mut frames = vec![];
    record(&mut harness, 4, &mut frames);
    let (message_id, text) = submitted(&mut harness);
    let queued = run(&thread, 2, RunStatus::Queued, Some(message_id.clone()));
    events(
        &mut harness,
        vec![
            DomainEventKind::MessageUpdated {
                message: message(&thread, message_id, &text),
            },
            DomainEventKind::RunUpdated { run: queued },
        ],
    );
    record(&mut harness, 6, &mut frames);

    assert_steady(&frames, settled.toolbar);
    assert_eq!(frames.last().unwrap().queue.len(), 1);
}

#[test]
fn sending_does_not_reflow_the_composer_while_it_waits_for_the_server() {
    let (shell, _) = busy_shell(&[]);
    let mut harness = harness(shell);
    let composer = harness.get_by_role(Role::MultilineTextInput);
    composer.click();
    composer.type_text("what next");
    harness.run_steps(3);

    harness.key_press(egui::Key::Enter);
    harness.step();
    let pending = placement(&harness);
    let mut frames = vec![];
    record(&mut harness, 4, &mut frames);
    for frame in &frames {
        assert!(
            (frame.input.top() - pending.input.top()).abs() < 0.5
                && (frame.input.height() - pending.input.height()).abs() < 0.5,
            "the composer reflowed while sending: {pending:?} then {frame:?}"
        );
    }
    assert!(
        harness.query_by_label_contains("Sending").is_some()
            || harness
                .output()
                .shapes
                .iter()
                .any(|clipped| matches!(&clipped.shape, Shape::Text(text) if text.galley.job.text.starts_with("Sending"))),
        "the composer still says it is sending"
    );
}

#[test]
fn steering_a_queued_follow_up_shrinks_the_panel_on_the_frame_it_changes() {
    let (shell, _) = busy_shell(&["steer me"]);
    let mut harness = harness(shell);
    let settled_with_queue = placement(&harness);
    assert_eq!(settled_with_queue.queue.len(), 1);

    harness
        .get_by_label_contains("Steer queued message")
        .click();
    let mut frames = vec![];
    record(&mut harness, 2, &mut frames);
    let command = harness
        .state_mut()
        .take_commands()
        .into_iter()
        .find_map(|command| match command {
            ClientCommand::SteerQueuedRun { run_id, .. } => Some(run_id),
            _ => None,
        })
        .expect("the row asked to steer its run");
    let mut steered = harness
        .state()
        .model
        .thread
        .as_ref()
        .unwrap()
        .runs
        .iter()
        .find(|run| run.id == command)
        .unwrap()
        .clone();
    steered.status = RunStatus::Steering;
    events(
        &mut harness,
        vec![DomainEventKind::RunUpdated {
            run: steered.clone(),
        }],
    );
    record(&mut harness, 3, &mut frames);
    steered.status = RunStatus::Completed;
    steered.completed_at = Some(now());
    events(
        &mut harness,
        vec![DomainEventKind::RunUpdated { run: steered }],
    );
    record(&mut harness, 6, &mut frames);

    assert_steady(&frames, settled_with_queue.toolbar);
    assert!(frames.last().unwrap().queue.is_empty());
}

#[test]
fn cancelling_and_queueing_from_the_server_keep_the_panel_in_place() {
    let (shell, thread) = busy_shell(&["first", "second"]);
    let mut harness = harness(shell);
    let settled = placement(&harness);
    let mut frames = vec![];
    let runs = harness.state().model.thread.as_ref().unwrap().runs.clone();

    for queued in runs.iter().filter(|run| run.status == RunStatus::Queued) {
        let mut cancelled = queued.clone();
        cancelled.status = RunStatus::Cancelled;
        events(
            &mut harness,
            vec![DomainEventKind::RunUpdated { run: cancelled }],
        );
        record(&mut harness, 3, &mut frames);
    }
    for text in ["third", "fourth", "fifth"] {
        let id = MessageId::new();
        events(
            &mut harness,
            vec![
                DomainEventKind::MessageUpdated {
                    message: message(&thread, id.clone(), text),
                },
                DomainEventKind::RunUpdated {
                    run: run(&thread, 9, RunStatus::Queued, Some(id)),
                },
            ],
        );
        record(&mut harness, 3, &mut frames);
    }

    assert_steady(&frames, settled.toolbar);
    assert_eq!(frames.last().unwrap().queue.len(), 3);
}
