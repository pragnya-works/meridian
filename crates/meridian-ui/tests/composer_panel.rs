//! The thread composer sits in a bottom panel whose content changes height
//! when a follow-up is queued, steered, sent or cancelled. Every frame must
//! show the panel at the height of what it draws: the composer's controls stay
//! anchored to the window's bottom edge and the transcript ends above it.

use chrono::{DateTime, TimeZone, Utc};
use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, Project, Run, RunStatus,
    RuntimeMode, Thread, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{EventId, MessageId, ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{DomainEvent, DomainEventKind};
use meridian_provider::{ProviderCapabilities, ProviderDescriptor};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

const TRANSCRIPT_TAIL: &str = "Last transcript line";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
}

fn thread(project_id: &ProjectId) -> Thread {
    Thread {
        id: ThreadId::new(),
        project_id: project_id.clone(),
        title: "Busy thread".to_owned(),
        title_state: Default::default(),
        model_selection: ModelSelection {
            provider_instance_id: "replay".to_owned(),
            model: None,
            options: Default::default(),
        },
        runtime_mode: RuntimeMode::Auto,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        created_at: now(),
        updated_at: now(),
        archived_at: None,
        queue_paused: false,
        settled_at: None,
        context_usage: None,
        last_provider_instance_id: None,
        agent_session: None,
    }
}

fn run(thread: &Thread, ordinal: u32, status: RunStatus, trigger: Option<MessageId>) -> Run {
    Run {
        id: RunId::new(),
        thread_id: thread.id.clone(),
        ordinal,
        status,
        trigger_message_id: trigger,
        root_node_id: None,
        created_at: now(),
        started_at: (status == RunStatus::Running).then(now),
        completed_at: None,
        error: None,
        metadata: Default::default(),
    }
}

fn message(thread: &Thread, id: MessageId, text: &str) -> Message {
    Message {
        id,
        thread_id: thread.id.clone(),
        run_id: None,
        role: MessageRole::User,
        text: text.to_owned(),
        attachments: vec![],
        status: MessageStatus::Completed,
        created_at: now(),
        updated_at: now(),
    }
}

/// A thread whose first turn is running, with a transcript long enough to
/// stick to the bottom, and `queued` follow-ups waiting behind it.
fn busy_shell(queued: &[&str]) -> (Shell, Thread) {
    let project = Project {
        id: ProjectId::new(),
        title: "Meridian".to_owned(),
        workspace_root: "/tmp/meridian".to_owned(),
        created_at: now(),
        updated_at: now(),
        archived_at: None,
    };
    let thread = thread(&project.id);
    let active = run(&thread, 1, RunStatus::Running, None);
    let mut turn_items = (0..40)
        .map(|index| TurnItem {
            id: TurnItemId::new(),
            thread_id: thread.id.clone(),
            run_id: Some(active.id.clone()),
            ordinal: index + 1,
            kind: TurnItemKind::AssistantMessage,
            status: TurnItemStatus::Completed,
            title: None,
            text: Some(format!("Transcript line {index}")),
            payload: None,
            created_at: now(),
            updated_at: now(),
        })
        .collect::<Vec<_>>();
    turn_items.last_mut().unwrap().text = Some(TRANSCRIPT_TAIL.to_owned());
    let mut runs = vec![active];
    let mut messages = vec![];
    for (index, text) in queued.iter().enumerate() {
        let id = MessageId::new();
        runs.push(run(
            &thread,
            index as u32 + 2,
            RunStatus::Queued,
            Some(id.clone()),
        ));
        messages.push(message(&thread, id, text));
    }
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![project]));
    shell.apply(ClientUpdate::Threads(vec![thread.clone()]));
    shell.apply(ClientUpdate::Providers(vec![ProviderDescriptor {
        instance_id: "replay".to_owned(),
        display_name: "Replay (offline)".to_owned(),
        driver: "replay".to_owned(),
        capabilities: ProviderCapabilities {
            steer: true,
            ..ProviderCapabilities::default()
        },
    }]));
    shell.model.select_thread(thread.id.clone());
    shell.apply(ClientUpdate::ThreadState {
        load_id: 1,
        thread_id: thread.id.clone(),
        state: Box::new(ThreadState {
            thread: Some(thread.clone()),
            runs,
            messages,
            turn_items,
            ..ThreadState::default()
        }),
    });
    shell.take_commands();
    (shell, thread)
}

fn harness(shell: Shell) -> Harness<'static, Shell> {
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, shell| shell.ui(ui), shell);
    harness.run_steps(6);
    harness
}

fn events(harness: &mut Harness<'_, Shell>, kinds: Vec<DomainEventKind>) {
    let thread_id = harness
        .state()
        .model
        .thread
        .as_ref()
        .unwrap()
        .thread
        .as_ref()
        .unwrap()
        .id
        .clone();
    let events = kinds
        .into_iter()
        .enumerate()
        .map(|(index, kind)| meridian_store::StoredEvent {
            sequence: 100 + index as i64,
            event: DomainEvent {
                id: EventId::new(),
                thread_id: thread_id.clone(),
                run_id: None,
                occurred_at: now(),
                kind,
            },
        })
        .collect();
    harness.state_mut().apply(ClientUpdate::Events(events));
}

/// Where the bottom panel's pieces were painted on one frame.
#[derive(Debug)]
struct Placement {
    /// The attach button: the composer toolbar's left end.
    toolbar: egui::Rect,
    /// The composer's box as painted. The text field inside it can be taller
    /// and scroll.
    input: egui::Rect,
    /// The state label of each queued row, top to bottom.
    queue: Vec<egui::Rect>,
    /// The transcript's last line as painted, if any of it is in view.
    tail: Option<egui::Rect>,
}

fn placement(harness: &Harness<'_, Shell>) -> Placement {
    let tail = harness
        .output()
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Text(text) if text.galley.job.text == TRANSCRIPT_TAIL => {
                let rect = text.visual_bounding_rect().intersect(clipped.clip_rect);
                rect.is_positive().then_some(rect)
            }
            _ => None,
        });
    let toolbar = harness.get_by_label("Attach files").rect();
    let input = harness
        .output()
        .shapes
        .iter()
        .flat_map(|clipped| match &clipped.shape {
            // A frame with a shadow paints the shadow and the box together.
            Shape::Vec(shapes) => shapes.iter().collect(),
            shape => vec![shape],
        })
        .find_map(|shape| match shape {
            Shape::Rect(rect)
                if rect.corner_radius
                    == egui::CornerRadius::same(meridian_ui::theme::RADIUS_XL)
                    && rect.blur_width == 0.0
                    && rect.rect.contains_rect(toolbar) =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .expect("the composer box is painted");
    Placement {
        toolbar,
        input,
        queue: harness
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Text(text)
                    if ["Queued", "Steering…"].contains(&text.galley.job.text.as_str()) =>
                {
                    Some(text.visual_bounding_rect())
                }
                _ => None,
            })
            .collect(),
        tail,
    }
}

fn record(harness: &mut Harness<'_, Shell>, frames: usize, into: &mut Vec<Placement>) {
    for _ in 0..frames {
        harness.step();
        into.push(placement(harness));
    }
}

/// Every frame keeps the toolbar where the settled layout puts it, keeps
/// queued rows above the composer, and ends the transcript above both, at
/// the same place on every frame that shows the same panel.
fn assert_steady(frames: &[Placement], toolbar: egui::Rect) {
    let mut tails = std::collections::HashMap::new();
    for (index, frame) in frames.iter().enumerate() {
        assert!(
            (frame.toolbar.top() - toolbar.top()).abs() < 0.5,
            "frame {index}: the composer toolbar moved from {} to {}\n{frames:#?}",
            toolbar.top(),
            frame.toolbar.top(),
        );
        let panel_top = frame
            .queue
            .first()
            .map_or(frame.input.top(), |row| row.top());
        for row in &frame.queue {
            assert!(
                row.bottom() < frame.input.top(),
                "frame {index}: a queued row overlaps the composer\n{frame:#?}"
            );
        }
        if let Some(tail) = frame.tail {
            assert!(
                tail.bottom() < panel_top,
                "frame {index}: the transcript runs under the composer\n{frame:#?}"
            );
            let panel = (
                frame.queue.len(),
                (frame.input.height() * 2.0).round() as i32,
            );
            let settled = *tails.entry(panel).or_insert(tail.bottom());
            assert!(
                (tail.bottom() - settled).abs() < 0.5,
                "frame {index}: the transcript's last line moved from {settled} to {} \
                 under the same panel\n{frames:#?}",
                tail.bottom()
            );
        }
    }
}

fn submitted(harness: &mut Harness<'_, Shell>) -> (MessageId, String) {
    harness
        .state_mut()
        .take_commands()
        .into_iter()
        .find_map(|command| match command {
            ClientCommand::SendMessage {
                message_id, text, ..
            }
            | ClientCommand::SteerMessage {
                message_id, text, ..
            } => Some((message_id, text)),
            _ => None,
        })
        .expect("the composer submitted its draft")
}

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

#[test]
fn typing_new_lines_grows_the_composer_upward_without_a_dropped_frame() {
    let (shell, _) = busy_shell(&["queued"]);
    let mut harness = harness(shell);
    let composer = harness.get_by_role(Role::MultilineTextInput);
    composer.click();
    composer.type_text("one");
    harness.run_steps(3);
    let settled = placement(&harness);
    let mut frames = vec![];
    for line in ["two", "three", "four", "five"] {
        harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
        record(&mut harness, 1, &mut frames);
        harness
            .get_by_role(Role::MultilineTextInput)
            .type_text(line);
        record(&mut harness, 1, &mut frames);
    }
    assert_steady(&frames, settled.toolbar);
    let grown = frames.last().unwrap().input.height() - settled.input.height();
    assert!(grown > 20.0, "the composer grew by {grown}\n{frames:#?}");
}

fn passes(harness: &Harness<'_, Shell>) -> usize {
    harness.output().platform_output.num_completed_passes
}

/// How many passes each of the next `frames` frames took.
fn pass_counts(harness: &mut Harness<'_, Shell>, frames: usize) -> Vec<usize> {
    (0..frames)
        .map(|_| {
            harness.step();
            passes(harness)
        })
        .collect()
}

fn queue_one(harness: &mut Harness<'_, Shell>, thread: &Thread, text: &str) {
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

fn painted_top(harness: &Harness<'_, Shell>, text: &str) -> Option<f32> {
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
    // The live timer, spinner and queued rows repaint continuously; none of
    // that may cost a second layout pass.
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
    // The dock's height is known before drawing, so its arrival, collapse
    // and expansion stay single-pass on every animated frame.
    let mut counts = pass_counts(&mut harness, 40);
    harness.get_by_label_contains("plan details").click();
    counts.extend(pass_counts(&mut harness, 30));
    harness.get_by_label_contains("plan details").click();
    counts.extend(pass_counts(&mut harness, 30));
    assert!(counts.iter().all(|&count| count == 1), "{counts:?}");
}

#[test]
fn one_enter_sends_one_message_and_keeps_the_composer_focused() {
    let (shell, thread) = busy_shell(&[]);
    let mut harness = harness(shell);
    harness.get_by_role(Role::MultilineTextInput).click();
    harness
        .get_by_role(Role::MultilineTextInput)
        .type_text("once");
    harness.run_steps(3);
    harness.key_press(egui::Key::Enter);
    harness.run_steps(3);
    let sends = harness
        .state_mut()
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::SendMessage {
                message_id, text, ..
            } => Some((message_id, text)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(sends.len(), 1, "{sends:?}");
    let (message_id, text) = sends.into_iter().next().unwrap();
    events(
        &mut harness,
        vec![
            DomainEventKind::MessageUpdated {
                message: message(&thread, message_id.clone(), &text),
            },
            DomainEventKind::RunUpdated {
                run: run(&thread, 2, RunStatus::Queued, Some(message_id)),
            },
        ],
    );
    harness.run_steps(4);
    assert!(
        harness
            .get_by_role(Role::MultilineTextInput)
            .accesskit_node()
            .is_focused(),
        "the composer keeps the keyboard after the redrawn frame"
    );
    harness
        .get_by_role(Role::MultilineTextInput)
        .type_text("next");
    harness.run_steps(2);
    assert_eq!(harness.state().composer_text(), Some("next"));
}

#[test]
fn a_transcript_scrolled_up_stays_where_the_reader_left_it() {
    let (shell, thread) = busy_shell(&[]);
    let mut harness = harness(shell);
    harness.hover_at(egui::pos2(700.0, 300.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 400.0),
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
        phase: egui::TouchPhase::Move,
    });
    harness.run_steps(60);
    let line = "Transcript line 20";
    let before = painted_top(&harness, line).expect("the reader scrolled to line 20");
    assert!(
        painted_top(&harness, TRANSCRIPT_TAIL).is_none_or(|top| top > 600.0),
        "the transcript is scrolled away from its end"
    );

    queue_one(&mut harness, &thread, "later");
    for frame in 0..10 {
        harness.step();
        let top = painted_top(&harness, line).expect("line 20 stays in view");
        assert!(
            (top - before).abs() < 0.5,
            "frame {frame}: line 20 moved from {before} to {top}"
        );
    }
}

#[test]
fn switching_between_threads_with_different_queues_lands_in_place() {
    let (shell, busy) = busy_shell(&["one", "two", "three"]);
    let mut harness = harness(shell);
    let toolbar = placement(&harness).toolbar;
    let busy_state = harness.state().model.thread.clone().unwrap();
    let quiet = Thread {
        id: ThreadId::new(),
        title: "Quiet thread".to_owned(),
        ..busy.clone()
    };
    let quiet_state = ThreadState {
        thread: Some(quiet.clone()),
        ..busy_state.clone()
    };
    let quiet_state = ThreadState {
        runs: quiet_state.runs[..1].to_vec(),
        messages: vec![],
        ..quiet_state
    };
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(vec![busy.clone(), quiet.clone()]));
    for (state, queued) in [(&quiet_state, 0), (&busy_state, 3), (&quiet_state, 0)] {
        let thread_id = state.thread.as_ref().unwrap().id.clone();
        let commands = harness.state_mut().model.select_thread(thread_id.clone());
        let Some(ClientCommand::LoadThread { load_id, .. }) = commands.into_iter().next() else {
            panic!("selecting a thread loads it");
        };
        harness.state_mut().apply(ClientUpdate::ThreadState {
            load_id,
            thread_id,
            state: Box::new(state.clone()),
        });
        let mut frames = vec![];
        record(&mut harness, 4, &mut frames);
        assert_steady(&frames, toolbar);
        assert_eq!(frames.last().unwrap().queue.len(), queued);
    }
}
