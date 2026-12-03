//! Small widgets shared by the views. Icons use bundled Lucide vectors.

use crate::theme;
use egui::{
    Align2, Color32, CornerRadius, Frame, Margin, Rect, Response, RichText, Role, Sense, Shape,
    Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, WidgetText, pos2, vec2,
};
use std::time::Duration;

pub fn input_bar() -> Frame {
    Frame::new()
        .fill(theme::CODE)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(10, 4))
}

pub fn bar_text<'a>(value: &'a mut String, hint: &str) -> TextEdit<'a> {
    TextEdit::singleline(value)
        .frame(Frame::NONE)
        .margin(Margin::ZERO)
        .font(theme::body(13.0))
        .hint_text(RichText::new(hint).color(theme::TEXT_MUTED))
        .min_size(vec2(0.0, 24.0))
        .align(Align2::LEFT_CENTER)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    ChevronRight,
    ChevronDown,
    Check,
    Copy,
    Cross,
    Plus,
    ArrowUp,
    Stop,
    Terminal,
    Pencil,
    File,
    Paperclip,
    Search,
    Globe,
    Sliders,
    Wrench,
    List,
    Alert,
    Folder,
    Dots,
    Compose,
    Shield,
    Question,
    Image,
    ChevronLeft,
    Download,
}

pub(crate) const ICON_INDICATOR: f32 = 14.0;
pub(crate) const ICON_INLINE: f32 = 16.0;
pub(crate) const ICON_LABEL: f32 = 18.0;
pub(crate) const ICON_TOOLBAR: f32 = 20.0;

pub fn icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_icon(ui, rect, icon, color);
    response
}

fn icon_image(icon: Icon) -> egui::Image<'static> {
    egui::Image::new(match icon {
        Icon::ChevronRight => egui::include_image!("../assets/lucide/chevron-right.svg"),
        Icon::ChevronDown => egui::include_image!("../assets/lucide/chevron-down.svg"),
        Icon::Check => egui::include_image!("../assets/lucide/check.svg"),
        Icon::Copy => egui::include_image!("../assets/lucide/copy.svg"),
        Icon::Cross => egui::include_image!("../assets/lucide/x.svg"),
        Icon::Plus => egui::include_image!("../assets/lucide/plus.svg"),
        Icon::ArrowUp => egui::include_image!("../assets/lucide/arrow-up.svg"),
        Icon::Stop => egui::include_image!("../assets/lucide/square.svg"),
        Icon::Terminal => egui::include_image!("../assets/lucide/terminal.svg"),
        Icon::Pencil => egui::include_image!("../assets/lucide/pencil.svg"),
        Icon::File => egui::include_image!("../assets/lucide/file-text.svg"),
        Icon::Paperclip => egui::include_image!("../assets/lucide/paperclip.svg"),
        Icon::Search => egui::include_image!("../assets/lucide/search.svg"),
        Icon::Globe => egui::include_image!("../assets/lucide/globe.svg"),
        Icon::Sliders => egui::include_image!("../assets/lucide/sliders-horizontal.svg"),
        Icon::Wrench => egui::include_image!("../assets/lucide/wrench.svg"),
        Icon::List => egui::include_image!("../assets/lucide/list-plus.svg"),
        Icon::Alert => egui::include_image!("../assets/lucide/triangle-alert.svg"),
        Icon::Folder => egui::include_image!("../assets/lucide/folder.svg"),
        Icon::Dots => egui::include_image!("../assets/lucide/ellipsis.svg"),
        Icon::Compose => egui::include_image!("../assets/lucide/square-pen.svg"),
        Icon::Shield => egui::include_image!("../assets/lucide/shield.svg"),
        Icon::Question => egui::include_image!("../assets/lucide/circle-help.svg"),
        Icon::Image => egui::include_image!("../assets/lucide/image.svg"),
        Icon::ChevronLeft => egui::include_image!("../assets/lucide/chevron-left.svg"),
        Icon::Download => egui::include_image!("../assets/lucide/download.svg"),
    })
}

pub fn paint_icon(ui: &Ui, rect: Rect, icon: Icon, color: Color32) {
    icon_image(icon).tint(color).paint_at(ui, rect);
}

pub(crate) fn attachment_row(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 0.0),
        egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
        contents,
    );
}

pub fn attachment_button(ui: &mut Ui, icon: Icon, name: &str) -> Response {
    let response = ui.add(
        egui::Button::image_and_text(
            icon_image(icon)
                .fit_to_exact_size(Vec2::splat(ICON_INLINE))
                .tint(theme::TEXT_MUTED),
            RichText::new(name)
                .font(theme::medium(13.0))
                .color(theme::TEXT_STRONG),
        )
        .min_size(vec2(0.0, 32.0))
        .truncate(),
    );
    describe_attachment(ui, name, response)
}

pub(crate) fn image_attachment_button(
    ui: &mut Ui,
    texture: &egui::TextureHandle,
    name: &str,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(104.0, 80.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let style = ui.style().interact(&response);
        ui.painter().rect(
            rect,
            6.0,
            style.weak_bg_fill,
            style.bg_stroke,
            StrokeKind::Inside,
        );
        let image_area = Rect::from_min_size(rect.min + vec2(4.0, 4.0), vec2(96.0, 56.0));
        let dimensions = texture.size_vec2();
        let size = dimensions
            * (image_area.width() / dimensions.x).min(image_area.height() / dimensions.y);
        egui::Image::new(texture)
            .corner_radius(4.0)
            .paint_at(ui, Rect::from_center_size(image_area.center(), size));
        let caption = single_line(ui, name, theme::medium(11.5), theme::TEXT_STRONG, 94.0);
        let pos = pos2(
            rect.center().x - caption.size().x * 0.5,
            rect.bottom() - 17.0,
        );
        ui.painter().galley(pos, caption, theme::TEXT_STRONG);
    }
    describe_attachment(ui, name, response)
}

fn describe_attachment(ui: &Ui, name: &str, response: Response) -> Response {
    response.widget_info(|| {
        WidgetInfo::labeled(Role::Button, ui.is_enabled(), format!("Preview {name}"))
    });
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.on_hover_text(format!("Preview {name}"))
}

/// Clickable row background with hover feedback, returning the click
/// response. Content is laid out by `add_contents` inside the row.
pub fn row<R>(
    ui: &mut Ui,
    selected: bool,
    height: f32,
    label: &str,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> (Response, R) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let fill = if selected {
        theme::SURFACE_HOVER
    } else if response.hovered() {
        theme::SURFACE
    } else {
        Color32::TRANSPARENT
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS_SM), fill);
    if selected {
        let bar = Rect::from_min_size(rect.left_top() + vec2(0.0, 7.0), vec2(2.0, height - 14.0));
        ui.painter()
            .rect_filled(bar, CornerRadius::same(1), theme::ACCENT);
    }
    let inner = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(10.0, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        add_contents,
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    (response, inner.inner)
}

pub(crate) fn single_line(
    ui: &Ui,
    label: &str,
    font: egui::FontId,
    color: egui::Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), font, color);
    job.wrap.max_width = width.max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

/// Rounded label used for providers, models, and modes.
pub fn pill(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) -> Response {
    let galley = single_line(
        ui,
        text,
        theme::medium(11.5),
        fg,
        ui.available_width().min(152.0) - 14.0,
    );
    let elided = galley.elided;
    let size = galley.size() + vec2(14.0, 6.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(255), bg);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, fg);
    if elided {
        response.on_hover_text(text)
    } else {
        response
    }
}

pub fn status_dot(ui: &mut Ui, color: Color32, pulse: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
    let alpha = if pulse {
        let time = ui.input(|input| input.time) as f32;
        0.45 + 0.55 * (0.5 + 0.5 * (time * 4.0).sin())
    } else {
        1.0
    };
    if pulse {
        ui.painter()
            .circle_filled(rect.center(), 5.0, color.gamma_multiply(alpha * 0.25));
    }
    ui.painter()
        .circle_filled(rect.center(), 3.5, color.gamma_multiply(alpha));
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

/// Text button with an optional leading icon. Sizes itself to content.
pub fn button(ui: &mut Ui, kind: ButtonKind, leading: Option<Icon>, label: &str) -> Response {
    let (fg, bg, hover_bg, border) = match kind {
        ButtonKind::Primary => (theme::ON_ACCENT, theme::ACCENT, theme::ACCENT_STRONG, None),
        ButtonKind::Secondary => (
            theme::TEXT_STRONG,
            theme::SURFACE_HOVER,
            theme::BORDER,
            Some(theme::BORDER_STRONG),
        ),
        ButtonKind::Ghost => (
            theme::TEXT_MUTED,
            Color32::TRANSPARENT,
            theme::SURFACE_HOVER,
            None,
        ),
        ButtonKind::Danger => (
            theme::DANGER,
            Color32::TRANSPARENT,
            theme::DANGER_WASH,
            Some(Color32::from_rgb(0x4a, 0x26, 0x2a)),
        ),
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium(13.0), fg);
    let icon_width = if leading.is_some() {
        ICON_LABEL + 6.0
    } else {
        0.0
    };
    let size = vec2(galley.size().x + icon_width + 22.0, 30.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let fill = if response.hovered() { hover_bg } else { bg };
    let border = if response.has_focus() {
        Some(theme::ACCENT_STRONG)
    } else {
        border
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS),
        fill,
        border.map_or(Stroke::NONE, |color| Stroke::new(1.0_f32, color)),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + 11.0;
    if let Some(leading) = leading {
        let icon_rect = Rect::from_center_size(
            pos2(x + ICON_LABEL / 2.0, rect.center().y),
            Vec2::splat(ICON_LABEL),
        );
        paint_icon(ui, icon_rect, leading, fg);
        x += icon_width;
    }
    ui.painter()
        .galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// Square icon-only button.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, tooltip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), tooltip));
    if response.hovered() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_SM),
            theme::SURFACE_HOVER,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS_SM),
            Stroke::new(1.0, theme::ACCENT_STRONG),
            StrokeKind::Inside,
        );
    }
    let color = if response.hovered() {
        theme::TEXT_STRONG
    } else {
        theme::TEXT_MUTED
    };
    // The paperclip fills its canvas more than the adjacent picker marks.
    let glyph_size = if icon == Icon::Paperclip || size < 28.0 {
        ICON_INLINE
    } else if size >= 36.0 {
        ICON_TOOLBAR
    } else {
        ICON_LABEL
    };
    paint_icon(
        ui,
        Rect::from_center_size(rect.center(), Vec2::splat(glyph_size)),
        icon,
        color,
    );
    response.on_hover_text(tooltip)
}

pub(crate) fn copy_button(
    ui: &mut Ui,
    id: egui::Id,
    size: f32,
    text: &str,
    label: &str,
    feedback: &str,
) -> Response {
    let now = ui.input(|input| input.time);
    let copied = ui.data(|data| data.get_temp::<f64>(id));
    let (icon, tooltip) = match copied.filter(|&until| until > now) {
        Some(until) => {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(until - now));
            (Icon::Check, feedback)
        }
        None => (Icon::Copy, label),
    };
    let response = icon_button(ui, icon, size, tooltip);
    if response.clicked() {
        ui.copy_text(text.to_owned());
        ui.data_mut(|data| data.insert_temp(id, now + 1.25));
        ui.ctx().request_repaint();
    }
    response
}

/// Uppercase section caption, as used in the sidebar.
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(
        egui::RichText::new(text.to_uppercase())
            .font(theme::medium(10.5))
            .color(theme::TEXT_FAINT)
            .extra_letter_spacing(0.6),
    );
}

/// Single-line label that truncates with an ellipsis instead of wrapping.
pub fn truncated(ui: &mut Ui, text: impl Into<WidgetText>) -> Response {
    ui.add(egui::Label::new(text).truncate())
}

pub fn centered_text(ui: &Ui, rect: Rect, text: &str, font: egui::FontId, color: Color32) {
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, text, font, color);
}

/// Meridian mark: a globe outline crossed by one meridian arc.
pub fn logomark(ui: &mut Ui, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    let center = rect.center();
    let radius = size * 0.42;
    let width = (size / 12.0).max(1.4);
    painter.circle_filled(center, radius, theme::ACCENT_WASH);
    painter.circle_stroke(center, radius, Stroke::new(width, theme::ACCENT));
    painter.add(Shape::ellipse_stroke(
        center,
        vec2(radius * 0.42, radius),
        Stroke::new(width, theme::ACCENT_STRONG),
    ));
    painter.circle_filled(
        center + vec2(radius * 0.42, 0.0),
        width * 1.3,
        theme::TEXT_STRONG,
    );
    response
}
/// Formats an age as a compact relative label: "now", "5m", "3h", "2d".
pub fn relative_time(
    then: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> String {
    let seconds = (now - then).num_seconds().max(0);
    match seconds {
        0..60 => "now".to_owned(),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        86_400..604_800 => format!("{}d", seconds / 86_400),
        _ => then.format("%b %-d").to_string(),
    }
}

/// Formats a duration as "850ms", "12s", or "3m 05s".
pub fn duration_label(millis: i64) -> String {
    let millis = millis.max(0);
    if millis < 1_000 {
        format!("{millis}ms")
    } else if millis < 60_000 {
        format!("{:.1}s", millis as f64 / 1_000.0)
    } else {
        format!("{}m {:02}s", millis / 60_000, (millis / 1_000) % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone, Utc};

    #[test]
    fn attachment_glyph_matches_inline_scale_with_a_toolbar_hit_target() {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut target = Rect::NOTHING;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            target = icon_button(ui, Icon::Paperclip, 36.0, "Attach files").rect;
        });
        output.textures_delta.clear();
        let glyph = output
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Rect(rect) if rect.brush.is_some() => Some(rect.rect),
                _ => None,
            })
            .expect("attachment glyph is painted");
        assert_eq!(target.size(), Vec2::splat(36.0));
        assert_eq!(glyph.size(), Vec2::splat(16.0));
        assert_eq!(glyph.center(), target.center());
    }

    #[test]
    fn icons_rasterize_at_the_painted_size_without_clipping() {
        let icons = [
            Icon::ChevronRight,
            Icon::ChevronDown,
            Icon::Check,
            Icon::Copy,
            Icon::Cross,
            Icon::Plus,
            Icon::ArrowUp,
            Icon::Stop,
            Icon::Terminal,
            Icon::Pencil,
            Icon::File,
            Icon::Paperclip,
            Icon::Search,
            Icon::Globe,
            Icon::Sliders,
            Icon::Wrench,
            Icon::List,
            Icon::Alert,
            Icon::Folder,
            Icon::Dots,
            Icon::Compose,
            Icon::Shield,
            Icon::Question,
            Icon::Image,
            Icon::ChevronLeft,
            Icon::Download,
        ];
        for scale in [1.0, 2.0] {
            let ctx = egui::Context::default();
            egui_extras::install_image_loaders(&ctx);
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 200.0))),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let sizes = [14.0, 16.0, 18.0, 20.0];
            let mut output = ctx.run_ui(input, |ui| {
                for size in sizes {
                    ui.horizontal(|ui| {
                        for glyph in icons {
                            icon(ui, glyph, size, Color32::WHITE);
                        }
                    });
                }
            });
            let textures = std::mem::take(&mut output.textures_delta.set);
            output.textures_delta.clear();
            let painted: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    let Shape::Rect(rect) = &shape.shape else {
                        return None;
                    };
                    let brush = rect.brush.as_ref()?;
                    assert!(shape.clip_rect.contains_rect(rect.rect));
                    Some((rect.rect, brush.fill_texture_id))
                })
                .collect();
            assert_eq!(painted.len(), icons.len() * sizes.len());
            for ((rect, id), (size, glyph)) in painted.into_iter().zip(
                sizes
                    .into_iter()
                    .flat_map(|size| icons.map(|glyph| (size, glyph))),
            ) {
                let px = (size * scale) as usize;
                let info = format!("{glyph:?}, {size} pt at {scale}×");
                assert_eq!(rect.size() * scale, Vec2::splat(px as f32), "{info}");
                assert_eq!(
                    rect.min.to_vec2() * scale,
                    (rect.min.to_vec2() * scale).round(),
                    "{info}"
                );
                let texture = &textures[&id][0];
                let egui::ImageData::Color(image) = &texture.image;
                assert_eq!(image.size, [px, px], "{info}");
                let mut ink = Rect::NOTHING;
                for (i, pixel) in image.pixels.iter().enumerate() {
                    let (x, y) = (i % px, i / px);
                    if pixel.a() >= 192 {
                        assert!(
                            x > 0 && y > 0 && x + 1 < px && y + 1 < px,
                            "{info} clips at raster edge"
                        );
                    }
                    if pixel.a() >= 128 {
                        ink.extend_with(pos2(x as f32 + 0.5, y as f32 + 0.5));
                    }
                }
                assert!(
                    ink.is_finite() && ink.size().max_elem() + 1.0 >= px as f32 * 0.45,
                    "{info} has too little ink: {ink:?}"
                );
                assert!(
                    (ink.center().to_vec2() - Vec2::splat(px as f32 / 2.0))
                        .abs()
                        .max_elem()
                        <= px as f32 * 0.12,
                    "{info} is off-center: {ink:?}"
                );
            }
        }
    }

    #[test]
    fn relative_time_buckets() {
        let now = Utc.with_ymd_and_hms(2026, 3, 10, 12, 0, 0).unwrap();
        assert_eq!(relative_time(now - Duration::seconds(5), now), "now");
        assert_eq!(relative_time(now - Duration::minutes(5), now), "5m");
        assert_eq!(relative_time(now - Duration::hours(3), now), "3h");
        assert_eq!(relative_time(now - Duration::days(2), now), "2d");
        assert_eq!(relative_time(now - Duration::days(30), now), "Feb 8");
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration_label(850), "850ms");
        assert_eq!(duration_label(12_340), "12.3s");
        assert_eq!(duration_label(185_000), "3m 05s");
    }
}
