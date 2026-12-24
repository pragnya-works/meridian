use super::{INSET, SHORT, TALL};
use crate::pickers::PickerMark;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Color32, CornerRadius, Rect, Response, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2,
    vec2,
};

pub(super) struct Row<'a> {
    pub(super) title: &'a str,
    pub(super) detail: &'a str,
    pub(super) tag: Option<&'a str>,
    pub(super) selected: bool,
    pub(super) value: Option<&'a str>,
    pub(super) mark: Option<PickerMark>,
    pub(super) brain: Option<f32>,
    pub(super) height: f32,
}

impl<'a> Row<'a> {
    pub(super) fn new(title: &'a str, detail: &'a str, selected: bool) -> Self {
        Self {
            title,
            detail,
            tag: None,
            selected,
            value: None,
            mark: None,
            brain: None,
            height: if detail.is_empty() { SHORT } else { TALL },
        }
    }

    pub(super) fn opens(mut self, value: &'a str) -> Self {
        self.value = Some(value);
        self
    }
}

pub(super) fn row(ui: &mut Ui, content: Row<'_>) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), content.height), Sense::click());
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            content.selected,
            content.title,
        );
        info.current_text_value = content
            .value
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        info
    });
    let hover = widgets::ease(
        ui,
        response.id.with("hover"),
        response.hovered() || response.has_focus(),
    );
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS),
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let mut left = rect.left() + INSET;
    let icon = |x: f32| {
        Rect::from_center_size(
            pos2(x + widgets::ICON_INLINE / 2.0, rect.center().y),
            Vec2::splat(widgets::ICON_INLINE),
        )
    };
    if let Some(mark) = content.mark {
        mark.paint_quiet(ui, icon(left), theme::text_muted());
        left += widgets::ICON_INLINE + 10.0;
    }
    let mut right = rect.right() - INSET;
    if content.value.is_some() {
        widgets::paint_icon(
            ui,
            icon(right - widgets::ICON_INLINE),
            Icon::ChevronRight,
            theme::text_faint(),
        );
        right -= widgets::ICON_INLINE + 6.0;
    } else if content.selected {
        widgets::paint_icon(
            ui,
            icon(right - widgets::ICON_INLINE),
            Icon::Check,
            theme::accent_strong(),
        );
        right -= widgets::ICON_INLINE + 10.0;
    }
    if let Some(value) = content.value {
        let galley = widgets::single_line(
            ui,
            value,
            theme::body(12.5),
            theme::text_faint(),
            (right - left) * 0.6,
        );
        right -= galley.size().x;
        ui.painter().galley(
            pos2(right, rect.center().y - galley.size().y / 2.0),
            galley,
            theme::text_faint(),
        );
        right -= 10.0;
        if let Some(filled) = content.brain {
            right -= widgets::ICON_INLINE;
            crate::pickers::paint_brain(ui, icon(right), filled, theme::text_muted());
            right -= 8.0;
        }
    }

    let title = widgets::single_line(
        ui,
        content.title,
        theme::medium(13.0),
        theme::text_strong(),
        right - left,
    );
    let mut elided = title.elided;
    let detail = (!content.detail.is_empty()).then(|| {
        widgets::single_line(
            ui,
            content.detail,
            theme::body(12.0),
            theme::text_faint(),
            right - left,
        )
    });
    let block = title.size().y + detail.as_ref().map_or(0.0, |galley| galley.size().y + 2.0);
    let top = (rect.center().y - block / 2.0).round();
    let after = left + title.size().x;
    let under = top + title.size().y + 2.0;
    ui.painter()
        .galley(pos2(left, top), title, theme::text_strong());
    if let Some(tag) = content.tag {
        let galley = widgets::single_line(ui, tag, theme::medium(10.5), theme::text_muted(), 60.0);
        let chip = Rect::from_min_size(
            pos2(after + 8.0, top + 1.0),
            vec2(galley.size().x + 12.0, galley.size().y + 2.0),
        );
        if chip.right() <= right {
            ui.painter()
                .rect_filled(chip, CornerRadius::same(4), theme::surface_hover());
            ui.painter().galley(
                chip.center() - galley.size() / 2.0,
                galley,
                theme::text_muted(),
            );
        }
    }
    if let Some(detail) = detail {
        elided |= detail.elided;
        ui.painter()
            .galley(pos2(left, under), detail, theme::text_faint());
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if elided {
        response
            .clone()
            .on_hover_text(if content.detail.is_empty() {
                content.title.to_owned()
            } else {
                format!("{}\n{}", content.title, content.detail)
            });
    }
    response
}

pub(super) fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
    ui.painter().hline(
        rect.x_range().shrink(INSET),
        rect.center().y,
        Stroke::new(1.0, theme::border()),
    );
}

pub(super) fn note(ui: &mut Ui, text: &str) {
    let width = ui.available_width();
    let galley = ui.painter().layout(
        text.to_owned(),
        theme::body(12.5),
        theme::text_muted(),
        width - INSET * 2.0,
    );
    let (rect, _) = ui.allocate_exact_size(vec2(width, galley.size().y + 18.0), Sense::hover());
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(INSET, 9.0))));
    child.add(egui::Label::new(galley));
}
