use super::PickerMark;
use crate::emoji::cluster;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{Color32, CornerRadius, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};

pub(crate) struct Choice<'a> {
    pub selected: bool,
    pub title: &'a str,
    pub detail: Option<&'a str>,
    pub mark: Option<(PickerMark, Color32)>,
    pub highlight: Option<&'a str>,
}

impl<'a> Choice<'a> {
    pub fn new(selected: bool, title: &'a str) -> Self {
        Self {
            selected,
            title,
            detail: None,
            mark: None,
            highlight: None,
        }
    }
}

pub(crate) const CHOICE_HEIGHT: f32 = 32.0;
const CHOICE_DETAIL_HEIGHT: f32 = 48.0;

pub(crate) fn choice(ui: &mut Ui, choice: Choice<'_>) -> bool {
    let height = if choice.detail.is_some() {
        CHOICE_DETAIL_HEIGHT
    } else {
        CHOICE_HEIGHT
    };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            choice.selected,
            choice.title,
        )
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
    let painter = ui.painter().with_clip_rect(rect);
    let mut text_x = rect.left() + 10.0;
    let Choice {
        selected,
        title,
        detail,
        mark,
        highlight,
    } = choice;
    if let Some((mark, color)) = mark {
        mark.paint(
            ui,
            Rect::from_center_size(
                pos2(rect.left() + 10.0 + 8.0, rect.center().y),
                Vec2::splat(widgets::ICON_TOOLBAR),
            ),
            color,
        );
        text_x += 16.0 + 10.0;
    }
    let check_width = 12.0 + widgets::ICON_INLINE + 8.0;
    let text_width = (rect.right() - text_x - check_width).max(0.0);
    let title_color = if selected {
        theme::text_strong()
    } else {
        theme::text().lerp_to_gamma(theme::text_strong(), hover)
    };
    let galley = title_galley(ui, title, highlight, title_color, text_width);
    let mut elided = galley.elided;
    let title_y = if detail.is_some() {
        rect.top() + 9.0
    } else {
        rect.center().y - galley.size().y / 2.0
    };
    painter.galley(pos2(text_x, title_y), galley, title_color);
    if let Some(detail) = detail {
        let galley = widgets::single_line(
            ui,
            detail,
            theme::body(12.0),
            theme::text_faint(),
            text_width,
        );
        elided |= galley.elided;
        painter.galley(
            pos2(text_x, rect.bottom() - 9.0 - galley.size().y),
            galley,
            theme::text_faint(),
        );
    }
    if selected {
        widgets::paint_icon(
            ui,
            Rect::from_center_size(
                pos2(
                    rect.right() - 12.0 - widgets::ICON_INLINE / 2.0,
                    rect.center().y,
                ),
                Vec2::splat(widgets::ICON_INLINE),
            ),
            Icon::Check,
            theme::accent_strong(),
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if elided {
        response.clone().on_hover_text(match detail {
            Some(detail) => format!("{title}\n{detail}"),
            None => title.to_owned(),
        });
    }
    response.clicked()
}

fn title_galley(
    ui: &Ui,
    title: &str,
    highlight: Option<&str>,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let font = theme::medium(13.0);
    let span = highlight.and_then(|needle| find_ignoring_case(title, needle));
    let Some((start, end)) = span else {
        return widgets::single_line(ui, title, font, color, width);
    };
    let mut job = egui::text::LayoutJob::default();
    let plain = egui::TextFormat::simple(font.clone(), color);
    let mut matched = egui::TextFormat::simple(font, theme::accent_strong());
    matched.underline = Stroke::new(1.0, theme::accent().gamma_multiply(0.6));
    job.append(&title[..start], 0.0, plain.clone());
    job.append(&title[start..end], 0.0, matched);
    job.append(&title[end..], 0.0, plain);
    cluster::keep_sections_whole(&mut job);
    job.wrap.max_width = width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

pub(super) fn find_ignoring_case(text: &str, needle: &str) -> Option<(usize, usize)> {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let length = needle.chars().count();
    text.char_indices().find_map(|(start, _)| {
        let rest = &text[start..];
        let end = rest
            .char_indices()
            .nth(length)
            .map_or(rest.len(), |(index, _)| index);
        (rest[..end].to_lowercase() == needle).then_some((start, start + end))
    })
}
