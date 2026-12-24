use super::{harness, now, set_statuses, shell_with_plan, update_plan};
use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{RunStatus, TurnItemStatus};
use meridian_core::ids::EventId;
use meridian_core::orchestration::{DomainEvent, DomainEventKind};
use meridian_ui::client::ClientUpdate;
use meridian_ui::shell::Shell;

struct Frame {
    pub(super) header: Option<egui::Rect>,
    pub(super) input: f32,
    rows: usize,
}

fn frame(harness: &Harness<'_, Shell>) -> Frame {
    let rows = harness
        .output()
        .shapes
        .iter()
        .filter(|clipped| {
            matches!(&clipped.shape, Shape::Text(text)
                if text.galley.job.text.starts_with("Step ")
                    && text.pos.y + text.galley.size().y / 2.0 < clipped.clip_rect.max.y)
        })
        .count();
    Frame {
        header: harness
            .query_by_label_contains("plan details")
            .map(|node| node.rect()),
        input: harness.get_by_role(Role::MultilineTextInput).rect().top(),
        rows,
    }
}

fn record(harness: &mut Harness<'_, Shell>, frames: usize) -> Vec<Frame> {
    (0..frames)
        .map(|_| {
            harness.step();
            frame(harness)
        })
        .collect()
}

fn assert_glides(frames: &[Frame], opening: bool) {
    let input = frames[0].input;
    for (index, pair) in frames.windows(2).enumerate() {
        let (before, after) = (&pair[0], &pair[1]);
        assert!(
            (after.input - input).abs() < 0.5,
            "frame {index}: composer moved from {input} to {}",
            after.input
        );
        let (Some(before_header), Some(after_header)) = (before.header, after.header) else {
            continue;
        };
        let step = after_header.top() - before_header.top();
        assert!(
            if opening { step <= 0.01 } else { step >= -0.01 },
            "frame {index}: header reversed by {step}"
        );
        assert!(step.abs() < 20.0, "frame {index}: header jumped by {step}");
        let room = after.input - after_header.bottom() - 30.0;
        if room > 30.0 {
            assert!(
                after.rows > 0,
                "frame {index}: {room}px of list without a row"
            );
        }
    }
}

#[test]
fn expanding_and_collapsing_glide_without_moving_the_composer() {
    let shell = shell_with_plan(&["in_progress", "pending", "pending"], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    let open = frame(&harness).header.unwrap();

    harness.get_by_label_contains("plan details").click();
    let closing = record(&mut harness, 30);
    assert_glides(&closing, false);
    let closed = closing.last().unwrap();
    assert_eq!(closed.rows, 0);
    assert!(
        (closed.header.unwrap().height() - 38.0).abs() < 0.5,
        "the closed card is just its header"
    );

    harness.get_by_label_contains("plan details").click();
    let opening = record(&mut harness, 30);
    assert_glides(&opening, true);
    assert!(
        opening.iter().any(|frame| {
            let header = frame.header.unwrap();
            header.top() < closed.header.unwrap().top() - 5.0 && header.top() > open.top() + 5.0
        }),
        "the card passes through in-between heights"
    );
    let end = opening.last().unwrap();
    assert_eq!(end.rows, 3);
    assert!((end.header.unwrap().top() - open.top()).abs() < 0.5);
}

#[test]
fn the_closed_card_has_no_progress_track_along_its_bottom_edge() {
    let shell = shell_with_plan(&["completed", "in_progress", "pending"], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    harness.get_by_label_contains("plan details").click();
    harness.run_steps(30);
    let header = frame(&harness).header.unwrap();
    let track = harness.get_by_role(Role::ProgressIndicator).rect();
    assert!(track.height() < 0.01, "track still takes {track:?}");
    let border = meridian_ui::theme::border();
    let strays = harness
        .output()
        .shapes
        .iter()
        .filter(|clipped| {
            let rect = clipped.shape.visual_bounding_rect();
            let hairline = rect.height() <= 3.0
                && rect.width() > header.width() / 2.0
                && (rect.top() - header.bottom()).abs() < 3.0;
            hairline
                && match &clipped.shape {
                    Shape::Rect(rect) => rect.fill == border,
                    Shape::Mesh(_) => true,
                    _ => false,
                }
        })
        .count();
    assert_eq!(strays, 0, "nothing is painted under the closed header");
}

#[test]
fn a_plan_that_arrives_glides_in_above_a_steady_composer() {
    let shell = shell_with_plan(&[], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    let before = frame(&harness);
    assert!(before.header.is_none());

    set_statuses(&mut harness, &["in_progress", "pending"]);
    let arriving = record(&mut harness, 40);
    assert_glides(&arriving, true);
    let heights = arriving
        .iter()
        .filter_map(|frame| frame.header.map(|header| before.input - header.top()))
        .collect::<Vec<_>>();
    let settled = *heights.last().unwrap();
    assert!(
        heights
            .iter()
            .filter(|height| **height < settled - 2.0)
            .count()
            >= 6,
        "the dock rises over several frames instead of popping in: {heights:?}"
    );
    assert_eq!(arriving.last().unwrap().rows, 2);
}

fn end_run(harness: &mut Harness<'_, Shell>, status: RunStatus) {
    let state = harness.state().model.thread.as_ref().unwrap();
    let mut run = state.runs[0].clone();
    let mut item = state.turn_items[0].clone();
    run.status = status;
    item.status = TurnItemStatus::Completed;
    item.updated_at = now();
    let events = [
        DomainEventKind::RunUpdated { run: run.clone() },
        DomainEventKind::TurnItemUpdated { item },
    ]
    .into_iter()
    .enumerate()
    .map(|(index, kind)| meridian_store::StoredEvent {
        sequence: 2 + index as i64,
        event: DomainEvent {
            id: EventId::new(),
            thread_id: run.thread_id.clone(),
            run_id: Some(run.id.clone()),
            occurred_at: now(),
            kind,
        },
    })
    .collect();
    harness.state_mut().apply(ClientUpdate::Events(events));
}

#[test]
fn a_plan_whose_run_stops_glides_out_instead_of_vanishing() {
    let shell = shell_with_plan(&["completed", "in_progress", "pending"], RunStatus::Running);
    let mut harness = harness(shell);
    harness.run_steps(4);
    let open = frame(&harness).header.unwrap();

    end_run(&mut harness, RunStatus::Interrupted);
    let leaving = record(&mut harness, 40);
    assert_glides(&leaving, false);
    let sinking = leaving
        .iter()
        .filter_map(|frame| frame.header)
        .filter(|header| header.top() > open.top() + 2.0)
        .count();
    assert!(sinking >= 6, "the dock sinks over several frames");
    assert!(leaving.last().unwrap().header.is_none());
}

#[test]
fn ending_the_run_does_not_bring_a_finished_plan_back() {
    let shell = shell_with_plan(&["completed", "completed"], RunStatus::Running);
    let mut harness = harness(shell);
    update_plan(&mut harness, |item| {
        item.updated_at = now() - chrono::TimeDelta::milliseconds(1_600);
    });
    harness.run_steps(30);
    assert!(frame(&harness).header.is_none(), "the finished plan left");

    end_run(&mut harness, RunStatus::Completed);
    for frame in record(&mut harness, 30) {
        assert!(frame.header.is_none(), "the run's final stamp re-pinned it");
    }
}
