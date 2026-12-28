use super::TimelineContext;
use crate::widgets::{self, Icon};
use crate::{pickers, theme};
use egui::{
    Align, CornerRadius, Layout, Rect, Response, RichText, Role, Sense, Stroke, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use meridian_core::domain::{ForkOrigin, Thread, ThreadState, TurnItemKind};
use meridian_core::ids::{RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::ForkPoint;
use std::collections::{HashMap, HashSet};

pub enum ForkAction {
    Start(ForkPoint),
    Edit(RunId),
    Open(ThreadId),
}

#[derive(Default)]
pub struct ForkControl<'a> {
    threads: &'a [Thread],
    by_turn: HashMap<&'a RunId, Vec<&'a Thread>>,
    ready: bool,
    pub action: Option<ForkAction>,
}

impl<'a> ForkControl<'a> {
    pub fn new(threads: &'a [Thread], ready: bool) -> Self {
        let mut by_turn = HashMap::<_, Vec<_>>::new();
        for thread in threads {
            let origin = thread.forked_from.as_ref();
            if let Some(run_id) = origin.and_then(|origin| origin.run_id.as_ref())
                && thread.archived_at.is_none()
            {
                by_turn.entry(run_id).or_default().push(thread);
            }
        }
        Self {
            threads,
            by_turn,
            ready,
            action: None,
        }
    }

    pub(super) fn of_turn(&self, run_id: &RunId) -> Vec<&'a Thread> {
        self.by_turn.get(run_id).cloned().unwrap_or_default()
    }
}

pub(super) fn branch_points(state: &ThreadState) -> HashSet<&TurnItemId> {
    let mut points = closing_replies(state).collect::<HashSet<_>>();
    points.extend(opening_messages(state));
    points
}

fn opening_messages(state: &ThreadState) -> impl Iterator<Item = &TurnItemId> {
    let mut passed = state
        .runs
        .iter()
        .filter(|run| run.steered_into().is_some())
        .map(|run| &run.id)
        .collect::<HashSet<_>>();
    state
        .turn_items
        .iter()
        .filter(|item| item.kind == TurnItemKind::UserMessage && !item.is_sub_agent_message())
        .filter(move |item| item.run_id.as_ref().is_some_and(|run| passed.insert(run)))
        .map(|item| &item.id)
}

fn closing_replies(state: &ThreadState) -> impl Iterator<Item = &TurnItemId> {
    let finished = state
        .runs
        .iter()
        .filter(|run| !run.status.is_active())
        .map(|run| &run.id)
        .collect::<HashSet<_>>();
    state
        .turn_items
        .iter()
        .filter(|item| {
            item.kind == TurnItemKind::AssistantMessage
                && item.parent_item_id.is_none()
                && item.text.as_deref().is_some_and(|text| !text.is_empty())
        })
        .filter_map(|item| {
            let run = item.run_id.as_ref()?;
            finished.contains(run).then_some((run, &item.id))
        })
        .collect::<HashMap<_, _>>()
        .into_values()
}

const BUTTON: f32 = 24.0;
const MIN_RULE: f32 = 24.0;
const RULE_GAP: f32 = 12.0;
const MENU: f32 = 264.0;
const ROW: f32 = 32.0;

pub(super) fn turn_button(
    ui: &mut Ui,
    run_id: &RunId,
    forks: &[&Thread],
    cx: &mut TimelineContext<'_>,
) {
    let after = || {
        ForkAction::Start(ForkPoint::After {
            run_id: run_id.clone(),
        })
    };
    if forks.is_empty() {
        let button = ui.add_enabled_ui(cx.forks.ready, |ui| {
            widgets::icon_button(ui, Icon::Fork, BUTTON, "Branch in new thread")
        });
        if button.inner.clicked() {
            cx.forks.action = Some(after());
        }
        return;
    }
    let button = count_button(ui, forks.len());
    pickers::popover(&button).width(MENU).show(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let start = ui.add_enabled_ui(cx.forks.ready, |ui| {
            widgets::menu_item(ui, Some(Icon::Fork), "Branch in new thread", theme::text())
        });
        if start.inner.clicked() {
            cx.forks.action = Some(after());
            ui.close();
        }
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
        let border = Stroke::new(1.0, theme::border());
        ui.painter().hline(line.x_range(), line.center().y, border);
        egui::ScrollArea::vertical()
            .max_height(ROW * 7.5)
            .show(ui, |ui| {
                for fork in forks {
                    if menu_row(ui, fork, cx).clicked() {
                        cx.forks.action = Some(ForkAction::Open(fork.id.clone()));
                        ui.close();
                    }
                }
            });
    });
}

pub(super) fn edit_button(ui: &mut Ui, run_id: &RunId, forks: &mut ForkControl<'_>) -> Response {
    let button = ui.add_enabled_ui(forks.ready, |ui| {
        widgets::icon_button(ui, Icon::Pencil, BUTTON, "Edit in a branch")
    });
    if button.inner.clicked() {
        forks.action = Some(ForkAction::Edit(run_id.clone()));
    }
    button.inner
}

fn menu_row(ui: &mut Ui, fork: &Thread, cx: &TimelineContext<'_>) -> Response {
    let label = format!("Open branch {}", fork.title);
    let (response, ()) = widgets::row(ui, false, ROW, &label, |ui, hovered| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(widgets::relative_time(fork.updated_at, cx.now))
                    .font(theme::body(12.0))
                    .color(theme::text_faint()),
            );
            ui.add_space(8.0);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let color = if hovered {
                    theme::text_strong()
                } else {
                    theme::text()
                };
                let title = RichText::new(&fork.title).font(theme::body(13.0));
                widgets::truncated(ui, title.color(color));
            });
        });
    });
    response
}

fn count_button(ui: &mut Ui, count: usize) -> Response {
    let font = theme::medium(12.0);
    let count_text =
        ui.painter()
            .layout_no_wrap(count.to_string(), font, egui::Color32::PLACEHOLDER);
    let width = 5.0 + widgets::ICON_INLINE + 4.0 + count_text.size().x + 7.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width.ceil(), BUTTON), Sense::click());
    let label = match count {
        1 => "1 branch".to_owned(),
        count => format!("{count} branches"),
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), &label));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    let radius = CornerRadius::same(theme::RADIUS_SM);
    ui.painter().rect_filled(
        rect,
        radius,
        egui::Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    widgets::focus_ring(ui, &response, radius);
    let color = theme::text_muted().lerp_to_gamma(theme::text_strong(), hover);
    let glyph = pos2(
        rect.left() + 5.0 + widgets::ICON_INLINE / 2.0,
        rect.center().y,
    );
    let glyph = Rect::from_center_size(glyph, Vec2::splat(widgets::ICON_INLINE));
    widgets::paint_icon(ui, glyph, Icon::Fork, color);
    let at = pos2(
        glyph.right() + 4.0,
        rect.center().y - count_text.size().y / 2.0,
    );
    ui.painter().galley(at, count_text, color);
    widgets::hand_on_hover(ui, &response);
    response.on_hover_text(label)
}

pub(crate) fn origin(ui: &mut Ui, origin: &ForkOrigin, forks: &mut ForkControl<'_>) {
    let source = crate::model::source_of(forks.threads, origin);
    let title = source.map_or(&origin.title, |thread| &thread.title);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), BUTTON), Sense::hover());
    let prefix = ui.painter().layout_no_wrap(
        "Branched from".to_owned(),
        theme::body(12.0),
        theme::text_faint(),
    );
    let fixed = widgets::ICON_INLINE + 6.0 + prefix.size().x + 4.0;
    let room = (rect.width() - fixed - 2.0 * (MIN_RULE + RULE_GAP)).max(0.0);
    let faint = egui::Color32::PLACEHOLDER;
    let name = widgets::single_line(ui, title, theme::medium(12.0), faint, room);
    let label = Rect::from_center_size(rect.center(), vec2(fixed + name.size().x, rect.height()));
    let (sense, role, says) = match source {
        Some(_) => (Sense::click(), Role::Link, format!("Branched from {title}")),
        None => (
            Sense::hover(),
            Role::Label,
            format!("Branched from {title}, which was deleted"),
        ),
    };
    let id = ui.make_persistent_id("fork-origin");
    let response = ui.interact(label.expand2(vec2(6.0, 0.0)), id, sense);
    response.widget_info(|| WidgetInfo::labeled(role, true, &says));
    let hovered = source.is_some() && response.hovered();
    let hover = widgets::ease(ui, id.with("hover"), hovered);
    let ink = match source {
        Some(_) => theme::text_muted().lerp_to_gamma(theme::text_strong(), hover),
        None => theme::text_faint(),
    };
    let middle = rect.center().y;
    let glyph = Rect::from_center_size(
        pos2(label.left() + widgets::ICON_INLINE / 2.0, middle),
        Vec2::splat(widgets::ICON_INLINE),
    );
    widgets::paint_icon(ui, glyph, Icon::Fork, theme::text_faint());
    let prefix_at = pos2(glyph.right() + 6.0, middle - prefix.size().y / 2.0);
    let name_at = pos2(label.right() - name.size().x, middle - name.size().y / 2.0);
    ui.painter().galley(prefix_at, prefix, theme::text_faint());
    ui.painter().galley(name_at, name, ink);
    let rule = Stroke::new(1.0, theme::border());
    for span in [
        rect.left()..=label.left() - RULE_GAP,
        label.right() + RULE_GAP..=rect.right(),
    ] {
        ui.painter().hline(span, middle.round() - 0.5, rule);
    }
    widgets::focus_ring(ui, &response, CornerRadius::same(theme::RADIUS_SM));
    if source.is_some() {
        widgets::hand_on_hover(ui, &response);
    }
    let hint = "Everything above comes from that thread. Files were not rewound.";
    if response.on_hover_text(hint).clicked() {
        forks.action = Some(ForkAction::Open(origin.thread_id.clone()));
    }
}
