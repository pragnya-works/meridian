use super::Entry;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::style::ScrollAnimation;
use egui::{Align, Layout, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};
use meridian_core::domain::TurnItemKind;

const RAIL_X: f32 = widgets::ICON_INLINE / 2.0;
pub(super) const RAIL_TEXT: f32 = 26.0;
const HOVER_BLEED: f32 = 8.0;
const RAIL_ROW: f32 = 32.0;
pub(super) const RAIL_GAP: f32 = 0.0;
pub(super) const CONTINUATION_GAP: f32 = 12.0;
const BLOCK_GAP: f32 = 24.0;
pub(super) const COPY_INSET: f32 = 5.0;
const DETAILS_PAD: f32 = 4.0;
const DETAILS_END: f32 = 12.0;

pub(super) fn gap(ui: &mut Ui, gap: f32) {
    ui.add_space(gap - ui.spacing().item_spacing.y);
}

pub(super) fn entry_gap(previous: &Entry<'_>, rail: bool, reply: bool) -> f32 {
    if matches!(previous, Entry::Item(item) if item.kind == TurnItemKind::UserMessage
        && item.text.as_deref().is_some_and(|text| !text.is_empty()))
    {
        4.0
    } else if previous.on_rail() && rail {
        RAIL_GAP
    } else if (previous.is_reply() && rail) || (previous.on_rail() && reply) {
        CONTINUATION_GAP
    } else {
        BLOCK_GAP
    }
}

pub(super) fn bring_into_view(ui: &Ui, top: f32) {
    let drawn = Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.min_rect().bottom());
    let align = if drawn.height() < ui.clip_rect().height() {
        Align::Center
    } else {
        Align::TOP
    };
    ui.scroll_to_rect_animation(drawn, Some(align), ScrollAnimation::none());
}

pub(super) fn connect(ui: &Ui, previous: Option<Rect>, node: Option<Rect>) -> Option<Rect> {
    if let (Some(previous), Some(node)) = (previous, node)
        && node.top() - previous.bottom() > RAIL_ROW
    {
        ui.painter().vline(
            node.center().x,
            (previous.bottom() + 5.0)..=(node.top() - 5.0),
            Stroke::new(1.0, theme::border_strong()),
        );
    }
    node
}

pub(super) fn rail_row(ui: &mut Ui, sense: Sense) -> (Rect, Rect, egui::Response) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), RAIL_ROW), sense);
    let node = Rect::from_center_size(
        pos2(rect.left() + RAIL_X, rect.center().y),
        Vec2::splat(widgets::ICON_INLINE),
    );
    (rect, node, response)
}

pub(super) fn row_content(
    ui: &mut Ui,
    rect: Rect,
    layout: Layout,
    add: impl FnOnce(&mut Ui),
) -> Rect {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("row_content")
            .max_rect(rect)
            .layout(layout),
    );
    add(&mut child);
    child.min_rect()
}

pub(super) fn rail_hover(ui: &Ui, rect: Rect, response: &egui::Response, active: bool) {
    let hover = widgets::ease(
        ui,
        response.id.with("hover"),
        active && (response.hovered() || response.has_focus()),
    );
    let rect = rect.expand2(vec2(HOVER_BLEED, 0.0));
    ui.painter().rect_filled(
        rect,
        theme::RADIUS,
        egui::Color32::TRANSPARENT.lerp_to_gamma(theme::surface(), hover),
    );
    if active && response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            theme::RADIUS,
            Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    if active && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

pub(super) fn caret(open: bool) -> Icon {
    if open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    }
}

pub(super) fn rail_details<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    gap(ui, DETAILS_PAD);
    let inner = ui
        .horizontal_top(|ui| {
            ui.add_space(RAIL_TEXT);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                add(ui)
            })
            .inner
        })
        .inner;
    gap(ui, DETAILS_END);
    inner
}

pub(super) fn rail_caret(ui: &Ui, open: bool, text_right: f32, center_y: f32) {
    let rect = Rect::from_center_size(
        pos2(text_right + 12.0, center_y),
        Vec2::splat(widgets::ICON_INDICATOR),
    );
    widgets::paint_icon(ui, rect, caret(open), theme::text_faint());
}
