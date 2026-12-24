//! The panel beside the chat that shows every sub-agent of a thread: what each
//! is doing now, and for the one that is open, what it was asked, every step
//! it took and what it reported.

use super::sub_agent_composer;
use super::subagent::{self, Phase, SubAgents, name};
use super::{Entry, TimelineContext, entries, prose_styles, show_rows};
use crate::selection;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, CornerRadius, Frame, Id, Layout, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, Vec2, pos2, vec2,
};
use meridian_core::domain::{ThreadState, TurnItem, TurnItemKind};
use std::time::Duration;

const HEADER_HEIGHT: f32 = 52.0;
const ROW_HEIGHT: f32 = 56.0;
const INDENT: f32 = 20.0;
const PAD: f32 = 12.0;

/// How many sub-agents are at work, or `None` in a thread that has had none.
pub(crate) fn at_work(state: &ThreadState) -> Option<usize> {
    // Most threads have none, and this runs every frame.
    let mut items = state.turn_items.iter();
    let mut requests = state.runtime_requests.iter();
    if !items.any(|item| item.parent_item_id.is_some() || subagent::is_launch(item))
        && !requests.any(|request| request.parent_item_id.is_some())
    {
        return None;
    }
    let (_, agents) = entries(state);
    let launches = state
        .turn_items
        .iter()
        .filter(|item| agents.below(&item.id).is_some());
    Some(
        launches
            .filter(|launch| agents.phase(launch).is_live())
            .count(),
    )
}

/// Draws the panel. Returns whether the user closed it.
pub(crate) fn show(ui: &mut Ui, state: &ThreadState, cx: &mut TimelineContext<'_>) -> bool {
    ui.set_min_size(ui.available_size());
    ui.spacing_mut().item_spacing.y = 0.0;
    let (_, agents) = entries(state);
    let launch = |id| {
        let found = state.turn_items.iter().find(|item| item.id == id);
        found.filter(|item| agents.below(&item.id).is_some())
    };
    // Rewinding the thread can take the open one away.
    let open = cx.agent.clone().and_then(launch);
    let close = match open {
        Some(open) => {
            let parent = open.parent_item_id.clone().and_then(launch);
            let close = agent_header(ui, open, parent, cx);
            agent(ui, open, state, &agents, cx);
            close
        }
        None => {
            *cx.agent = None;
            let close = list_header(ui);
            list(ui, state, &agents, cx);
            close
        }
    };
    if state
        .turn_items
        .iter()
        .any(|item| agents.below(&item.id).is_some() && agents.phase(item).is_live())
    {
        // Background work goes on after the run that would keep time moving.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    close
}

/// The bar on top, with the close button at its end.
fn header(ui: &mut Ui, add: impl FnOnce(&mut Ui)) -> bool {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEADER_HEIGHT), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::border()),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(PAD, 0.0)))
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            let close = widgets::icon_button(ui, Icon::Cross, 32.0, "Close agents").clicked();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 9.0;
                add(ui);
            });
            close
        },
    )
    .inner
}

fn list_header(ui: &mut Ui) -> bool {
    header(ui, |ui| {
        // In line with the rows below.
        ui.add_space(8.0);
        widgets::icon(ui, Icon::Agents, 16.0, theme::text_muted());
        ui.label(
            RichText::new("Agents")
                .font(theme::medium(13.0))
                .color(theme::text_strong()),
        );
    })
}

fn agent_header(
    ui: &mut Ui,
    launch: &TurnItem,
    parent: Option<&TurnItem>,
    cx: &mut TimelineContext<'_>,
) -> bool {
    header(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let to = parent.map_or("all agents", name);
        if widgets::icon_button(ui, Icon::ChevronLeft, 28.0, &format!("Back to {to}")).clicked() {
            *cx.agent = parent.map(|parent| parent.id.clone());
        }
        let title = name(launch);
        widgets::truncated(
            ui,
            RichText::new(title)
                .font(theme::medium(13.0))
                .color(theme::text_strong()),
        )
        .on_hover_text(title);
    })
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::medium(12.0))
            .color(theme::text_faint()),
    );
}

fn list(ui: &mut Ui, state: &ThreadState, agents: &SubAgents<'_>, cx: &mut TimelineContext<'_>) {
    // Those of the thread's own agent; the rest are listed below theirs.
    let launches = state
        .turn_items
        .iter()
        .filter(|item| item.parent_item_id.is_none() && agents.below(&item.id).is_some());
    let (live, done): (Vec<_>, Vec<_>) = launches.partition(|item| agents.phase(item).is_live());
    if live.is_empty() && done.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("No sub-agents in this thread")
                    .font(theme::body(13.0))
                    .color(theme::text_faint()),
            );
        });
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("agents")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (title, launches) in [
                ("Active", live),
                // The latest is the likeliest to be looked for.
                ("Finished", done.into_iter().rev().collect()),
            ] {
                if launches.is_empty() {
                    continue;
                }
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.add_space(PAD + 8.0);
                    heading(ui, title);
                });
                ui.add_space(6.0);
                for launch in launches {
                    branch(ui, launch, 0, agents, cx);
                }
            }
            ui.add_space(16.0);
        });
}

/// A sub-agent, and below it those it launched.
fn branch(
    ui: &mut Ui,
    launch: &TurnItem,
    depth: usize,
    agents: &SubAgents<'_>,
    cx: &mut TimelineContext<'_>,
) {
    row(ui, launch, depth, agents, cx);
    for launch in agents.launched_by(&launch.id) {
        branch(ui, launch, depth + 1, agents, cx);
    }
}

fn row(
    ui: &mut Ui,
    launch: &TurnItem,
    depth: usize,
    agents: &SubAgents<'_>,
    cx: &mut TimelineContext<'_>,
) {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    if response.clicked() {
        *cx.agent = Some(launch.id.clone());
    }
    let title = name(launch);
    let phase = agents.phase(launch);
    let detail = if phase == Phase::Working {
        agents.doing(&launch.id)
    } else {
        let steps = agents.steps_label(&launch.id);
        match (phase, steps) {
            (Phase::Done, Some(steps)) => steps,
            (Phase::Failed | Phase::Stopped, Some(steps)) => format!("{} · {steps}", phase.label()),
            _ => phase.label().to_owned(),
        }
    };
    response.widget_info(|| {
        let label = format!("Open {title}: {detail}");
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
    });
    let hovered = ui.rect_contains_pointer(rect);
    let hover = widgets::ease(ui, response.id.with("hover"), hovered);
    let shape = rect.shrink2(vec2(PAD - 4.0, 0.0));
    let radius = CornerRadius::same(theme::RADIUS);
    ui.painter().rect_filled(
        shape,
        radius,
        egui::Color32::TRANSPARENT.lerp_to_gamma(theme::surface(), hover),
    );
    if response.has_focus() {
        ui.painter()
            .rect_stroke(shape, radius, (1.0, theme::accent()), StrokeKind::Inside);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    // However deep the nesting, the name keeps half the row.
    let indent = (depth as f32 * INDENT).min(shape.width() * 0.3);
    let left = shape.left() + PAD + indent;
    let (upper, lower) = (rect.top() + 19.0, rect.top() + 39.0);
    phase.mark(
        ui,
        Rect::from_center_size(
            pos2(left + widgets::ICON_INLINE / 2.0, upper),
            Vec2::splat(widgets::ICON_INLINE),
        ),
    );
    let right = shape.right() - PAD;
    let stops = stop_button(ui, launch, phase, pos2(right - 8.0, upper), hovered, cx);
    let time = ui.painter().layout_no_wrap(
        clock(agents.millis(launch, cx.now)),
        theme::mono(11.5),
        theme::text_faint(),
    );
    let time_left = right - time.size().x;
    if !stops {
        ui.painter().galley(
            pos2(time_left, upper - time.size().y / 2.0),
            time,
            theme::text_faint(),
        );
    }
    let text = left + 24.0;
    let line = |label: &str, font, color, right: f32, y: f32| {
        let galley = widgets::single_line(ui, label, font, color, right - text);
        let elided = galley.elided;
        ui.painter()
            .galley(pos2(text, y - galley.size().y / 2.0), galley, color);
        elided
    };
    let cut = line(
        title,
        theme::medium(13.0),
        theme::text_strong(),
        time_left - 12.0,
        upper,
    );
    let color = if phase == Phase::Working {
        theme::text_muted()
    } else {
        phase.color()
    };
    let cut = line(&detail, theme::body(12.5), color, right, lower) || cut;
    if cut {
        response.on_hover_text(format!("{title}\n{detail}"));
    }
}

/// Stops a sub-agent from the list. The button takes the place of the time
/// while the pointer is over the row or the button has focus. Returns whether
/// it shows.
fn stop_button(
    ui: &mut Ui,
    launch: &TurnItem,
    phase: Phase,
    center: egui::Pos2,
    hovered: bool,
    cx: &mut TimelineContext<'_>,
) -> bool {
    if !cx.control.can_stop(launch)
        || !cx.control.connected
        || !phase.is_live()
        || phase == Phase::Stopping
    {
        return false;
    }
    let focus = Id::unique((&launch.id, "stop-focus"));
    let shows = hovered || ui.data(|data| data.get_temp(focus).unwrap_or(false));
    ui.scope(|ui| {
        if !shows {
            ui.set_opacity(0.0);
        }
        let label = format!("Stop {}", name(launch));
        let button = widgets::icon_button_at(ui, center, Icon::StopSolid, 24.0, &label);
        let focused = button.has_focus();
        ui.data_mut(|data| data.insert_temp(focus, focused));
        if button.clicked() {
            sub_agent_composer::stop(launch, cx);
        }
    });
    shows
}

/// Everything there is to one sub-agent, oldest first like the chat.
fn agent(
    ui: &mut Ui,
    launch: &TurnItem,
    state: &ThreadState,
    agents: &SubAgents<'_>,
    cx: &mut TimelineContext<'_>,
) {
    let below = agents.below(&launch.id).unwrap_or_default();
    let phase = agents.phase(launch);
    sub_agent_composer::show(ui, launch, phase, cx);
    egui::ScrollArea::vertical()
        .id_salt(("agent", launch.id.as_str()))
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            Frame::new().inner_margin(Margin::same(20)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                selection::area(ui, Id::unique("agent-text"), |ui| {
                    status(ui, launch, phase, agents, cx);
                    if let Some(brief) = subagent::brief(launch) {
                        ui.add_space(20.0);
                        heading(ui, "Task");
                        ui.add_space(6.0);
                        self::brief(ui, launch, brief);
                    }
                    if !below.is_empty() {
                        ui.add_space(20.0);
                        heading(ui, "Activity");
                        ui.add_space(6.0);
                        show_rows(ui, below, state, agents, cx);
                    }
                    if let Some(result) = result(launch, below) {
                        ui.add_space(20.0);
                        heading(ui, "Result");
                        ui.add_space(6.0);
                        prose_styles(ui, true);
                        let id = (&launch.id, "result");
                        crate::markdown::show(ui, cx.markdown, id, result);
                    }
                });
            });
        });
}

fn status(
    ui: &mut Ui,
    launch: &TurnItem,
    phase: Phase,
    agents: &SubAgents<'_>,
    cx: &TimelineContext<'_>,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (slot, _) = ui.allocate_exact_size(Vec2::splat(widgets::ICON_INLINE), Sense::hover());
        phase.mark(ui, slot);
        let color = match phase {
            Phase::Waiting(_) | Phase::Failed => phase.color(),
            _ => theme::text_muted(),
        };
        ui.label(
            RichText::new(phase.label())
                .font(theme::medium(12.5))
                .color(color),
        );
        let time = clock(agents.millis(launch, cx.now));
        let facts = match agents.steps_label(&launch.id) {
            Some(steps) => format!("{time} · {steps}"),
            None => time,
        };
        ui.label(
            RichText::new(facts)
                .font(theme::mono(11.5))
                .color(theme::text_faint()),
        );
    });
}

/// Briefs run long, so one scrolls in place instead of pushing the work away.
fn brief(ui: &mut Ui, launch: &TurnItem, text: &str) {
    egui::ScrollArea::vertical()
        .id_salt(("brief", launch.id.as_str()))
        .auto_shrink([false, true])
        .max_height(120.0)
        .show(ui, |ui| {
            selection::text(
                ui,
                Id::unique((&launch.id, "brief")),
                RichText::new(text)
                    .font(theme::body(13.0))
                    .line_height(Some(20.0))
                    .color(theme::text()),
            );
        });
}

/// What the sub-agent handed back, unless it is what it said last.
fn result<'a>(launch: &'a TurnItem, below: &[Entry<'_>]) -> Option<&'a str> {
    let result = subagent::result(launch)?;
    let said = below.iter().rev().find_map(|entry| match entry {
        Entry::Item(item) if item.kind == TurnItemKind::AssistantMessage => item.text.as_deref(),
        _ => None,
    });
    (said.map(str::trim) != Some(result)).then_some(result)
}

/// Whole units: a list of ticking tenths is noise.
fn clock(millis: i64) -> String {
    let seconds = millis.max(0) / 1_000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3_600, seconds / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::clock;

    #[test]
    fn time_is_told_in_whole_units() {
        assert_eq!(clock(-5), "0s");
        assert_eq!(clock(59_999), "59s");
        assert_eq!(clock(60_000), "1m 00s");
        assert_eq!(clock(3_599_999), "59m 59s");
        assert_eq!(clock(3_600_000), "1h 00m");
        assert_eq!(clock(7_380_000), "2h 03m");
    }
}
