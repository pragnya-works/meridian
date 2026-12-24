use super::{LABEL_WIDTH, Leading, TRIGGER_HEIGHT};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Color32, CornerRadius, Popup, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};

pub(crate) fn popover_id(button: &Response) -> egui::Id {
    Popup::default_response_id(button)
}

pub(crate) fn popover<'a>(button: &Response) -> Popup<'a> {
    let id = popover_id(button);
    let open = Popup::is_id_open(&button.ctx, id);
    let rise = button
        .ctx
        .animate_bool_with_time(id.with("rise"), open, 0.18);
    let rise = 1.0 - (1.0 - rise).powi(3);
    Popup::menu(button)
        .frame(widgets::menu_frame())
        .gap(6.0 + 6.0 * (1.0 - rise))
}

pub(super) fn trigger(ui: &mut Ui, leading: Leading, label: &str, enabled: bool) -> Response {
    trigger_with(ui, leading, label, Some(LABEL_WIDTH), enabled)
}

fn trigger_with(
    ui: &mut Ui,
    leading: Leading,
    label: &str,
    label_width: Option<f32>,
    enabled: bool,
) -> Response {
    trigger_as(ui, leading, Shown::named(label), label_width, enabled)
}

pub(super) struct Shown<'a> {
    pub(super) name: &'a str,
    pub(super) text: &'a str,
    pub(super) color: Option<Color32>,
    owner: Option<&'a str>,
    suffix: Option<(&'a str, Color32)>,
}

impl<'a> Shown<'a> {
    pub(super) fn named(label: &'a str) -> Self {
        Self {
            name: label,
            text: label,
            color: None,
            owner: None,
            suffix: None,
        }
    }

    pub(super) fn then(self, text: &'a str, color: Color32) -> Self {
        Self {
            suffix: Some((text, color)),
            ..self
        }
    }

    pub(super) fn of(self, owner: &'a str) -> Self {
        Self {
            owner: Some(owner),
            ..self
        }
    }

    pub(super) fn spoken(name: &'a str, text: &'a str) -> Self {
        Self {
            name,
            text,
            color: None,
            owner: None,
            suffix: None,
        }
    }

    pub(super) fn inherited(name: &'a str, value: &'a str) -> Self {
        Self {
            name,
            text: value,
            color: Some(theme::text_faint()),
            owner: None,
            suffix: None,
        }
    }
}

pub(super) fn trigger_as(
    ui: &mut Ui,
    leading: Leading,
    reads: Shown<'_>,
    label_width: Option<f32>,
    enabled: bool,
) -> Response {
    let label = reads.name;
    let base = reads.color.unwrap_or(if enabled {
        theme::text_muted()
    } else {
        theme::text_faint()
    });
    let shown = label_width.map_or("", |_| reads.text);
    let galley = widgets::single_line(
        ui,
        shown,
        theme::medium(12.5),
        base,
        label_width.unwrap_or(0.0),
    );
    let elided = galley.elided || label_width.is_none();
    const PADDING: f32 = 8.0;
    const GAP: f32 = 6.0;
    let trailing = if enabled {
        GAP + widgets::ICON_INDICATOR
    } else {
        0.0
    };
    let leading_width = if label_width.is_some() {
        leading.width()
    } else {
        widgets::ICON_INLINE
    };
    let suffix = reads.suffix.map(|(text, color)| {
        let galley = widgets::single_line(ui, text, theme::medium(12.5), color, LABEL_WIDTH);
        (galley, color)
    });
    let suffix_width = suffix
        .as_ref()
        .map_or(0.0, |(galley, _)| galley.size().x + GAP);
    let width = galley.size().x + suffix_width + leading_width + PADDING * 2.0 + trailing;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, TRIGGER_HEIGHT), sense);
    response.widget_info(|| {
        let mut info =
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled() && enabled, label);
        let value = (reads.text != label).then_some(reads.text);
        let spoken: Vec<&str> = [value, reads.owner, reads.suffix.map(|(text, _)| text)]
            .into_iter()
            .flatten()
            .collect();
        info.current_text_value = (!spoken.is_empty()).then(|| spoken.join(" · "));
        info
    });
    let open = enabled && Popup::is_id_open(ui.ctx(), popover_id(&response));
    let hover = widgets::ease(ui, response.id.with("hover"), enabled && response.hovered());
    let turned = widgets::ease(ui, response.id.with("open"), open);
    let lit = hover.max(turned);
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS),
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), lit),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let color = base.lerp_to_gamma(theme::text_strong(), lit);
    let mut x = rect.left() + PADDING;
    leading.paint(
        ui,
        Rect::from_min_size(
            pos2(x, rect.center().y - widgets::ICON_INLINE / 2.0),
            Vec2::splat(widgets::ICON_INLINE),
        ),
        color,
    );
    x += leading_width;
    let text_size = galley.size();
    ui.painter()
        .galley(pos2(x, rect.center().y - text_size.y / 2.0), galley, color);
    if let Some((galley, color)) = suffix {
        let top = rect.center().y - galley.size().y / 2.0;
        ui.painter()
            .galley(pos2(x + text_size.x + GAP, top), galley, color);
    }
    if enabled {
        let chevron = Rect::from_center_size(
            pos2(
                rect.right() - PADDING - widgets::ICON_INDICATOR / 2.0,
                rect.center().y,
            ),
            Vec2::splat(widgets::ICON_INDICATOR),
        );
        widgets::icon_image(Icon::ChevronDown)
            .tint(color)
            .rotate(std::f32::consts::PI * turned, Vec2::splat(0.5))
            .paint_at(ui, chevron);
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    if elided {
        response.on_hover_text(reads.text)
    } else {
        response
    }
}
