use super::TimelineContext;
use crate::{selection, theme};
use egui::epaint::Mesh;
use egui::{
    Color32, CornerRadius, Frame, Galley, Id, Margin, Rect, Role, Sense, Shape, Stroke, StrokeKind,
    Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use std::sync::Arc;

pub(super) const SHEET_X: i8 = 12;
const SHEET_Y: i8 = 10;
const FADE: f32 = 40.0;
const SLACK: f32 = 36.0;
const TOGGLE: f32 = 24.0;
const APART: f32 = 4.0;

pub(super) fn sheet<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let fill = ui.visuals().faint_bg_color;
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(theme::RADIUS_MD))
        .show(ui, |ui| {
            ui.visuals_mut().faint_bg_color = theme::raised();
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui)
        })
        .inner
}

pub(super) fn text_sheet<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui, Color32) -> R) -> R {
    let fill = ui.visuals().faint_bg_color;
    sheet(ui, |ui| {
        Frame::new()
            .inner_margin(Margin::symmetric(SHEET_X, SHEET_Y))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add(ui, fill)
            })
            .inner
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Keep {
    Start,
    End,
}

#[derive(Clone, Copy)]
pub(super) struct Fold<'a> {
    pub key: &'a str,
    pub keep: Keep,
    pub limit: f32,
    pub behind: Color32,
}

impl Fold<'_> {
    pub(super) fn text(
        self,
        ui: &mut Ui,
        id: Id,
        galley: &Arc<Galley>,
        all: &str,
        cx: &mut TimelineContext<'_>,
    ) {
        let height = galley.size().y;
        let folds = height > self.limit + SLACK;
        let open = !folds || cx.is_open(self.key, false);
        if folds && self.keep == Keep::End {
            toggle(ui, self.key, open, all, cx);
        }
        let limit = if open { height } else { self.limit };
        let skip = match self.keep {
            Keep::Start => 0.0,
            Keep::End => height - limit,
        };
        window(ui, limit, skip, |ui| {
            let rect = Rect::from_min_size(ui.max_rect().min, galley.size());
            ui.advance_cursor_after_rect(rect);
            selection::paint(ui, id, rect, galley);
        });
        if folds {
            if !open {
                self.fade(ui);
            }
            if self.keep == Keep::Start {
                ui.add_space(APART);
                toggle(ui, self.key, open, all, cx);
            }
        }
    }

    pub(super) fn block(
        self,
        ui: &mut Ui,
        all: &str,
        cx: &mut TimelineContext<'_>,
        add: impl FnOnce(&mut Ui),
    ) {
        let open = cx.is_open(self.key, false);
        let limit = if open { f32::INFINITY } else { self.limit };
        let height = window(ui, limit, 0.0, add);
        if height > self.limit {
            if !open {
                self.fade(ui);
            }
            ui.add_space(APART);
            toggle(ui, self.key, open, all, cx);
        }
    }

    fn fade(self, ui: &Ui) {
        let shown = Rect::from_x_y_ranges(
            ui.max_rect().x_range(),
            (ui.min_rect().bottom() - self.limit)..=ui.min_rect().bottom(),
        );
        let (edge, inner) = match self.keep {
            Keep::Start => (shown.bottom(), shown.bottom() - FADE),
            Keep::End => (shown.top(), shown.top() + FADE),
        };
        let mut mesh = Mesh::default();
        for (y, color) in [(edge, self.behind), (inner, Color32::TRANSPARENT)] {
            mesh.colored_vertex(pos2(shown.left(), y), color);
            mesh.colored_vertex(pos2(shown.right(), y), color);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(1, 2, 3);
        ui.painter().add(Shape::mesh(mesh));
    }
}

fn window(ui: &mut Ui, limit: f32, skip: f32, add: impl FnOnce(&mut Ui)) -> f32 {
    let at = ui.available_rect_before_wrap();
    let shown = Rect::from_min_size(at.min, vec2(at.width(), limit));
    let mut child = ui.new_child(UiBuilder::new().id_salt("excerpt").max_rect(
        Rect::from_min_size(at.min - vec2(0.0, skip), vec2(at.width(), f32::INFINITY)),
    ));
    child.set_clip_rect(shown.intersect(ui.clip_rect()));
    add(&mut child);
    let height = child.min_rect().height();
    ui.allocate_space(vec2(at.width(), (height - skip).min(limit)));
    height
}

fn toggle(ui: &mut Ui, key: &str, open: bool, all: &str, cx: &mut TimelineContext<'_>) {
    let label = if open { "Show less" } else { all };
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), theme::medium(12.0), Color32::PLACEHOLDER);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), TOGGLE), Sense::hover());
    let rect = Rect::from_min_size(row.min, vec2(galley.size().x, TOGGLE));
    let response = ui.interact(rect, ui.make_persistent_id((key, "toggle")), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(open));
    let color = if response.hovered() || response.has_focus() {
        theme::text_strong()
    } else {
        theme::text_muted()
    };
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand2(vec2(4.0, 0.0)),
            theme::RADIUS_SM,
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    ui.painter().galley(
        pos2(rect.left(), rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    if response.clicked() {
        cx.toggle(key);
    }
}
