//! Small widgets shared by the views. Icons use bundled Phosphor vectors.

use crate::theme;
use egui::{
    Align2, Color32, CornerRadius, Frame, Margin, Rect, Response, RichText, Role, Sense, Shape,
    Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, WidgetText, pos2, vec2,
};
use std::time::Duration;

pub fn input_bar() -> Frame {
    Frame::new()
        .fill(theme::CODE)
        .stroke(Stroke::new(1.0, theme::BORDER))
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
    ChevronLeft,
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
    ShieldCheck,
    Question,
    Image,
    Download,
    Branch,
    Code,
    Brain,
    Lightning,
    Archive,
    Queue,
    Undo,
}

pub(crate) const ICON_INDICATOR: f32 = 12.0;
pub(crate) const ICON_INLINE: f32 = 14.0;
pub(crate) const ICON_LABEL: f32 = 16.0;
pub(crate) const ICON_TOOLBAR: f32 = 18.0;

pub fn icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_icon(ui, rect, icon, color);
    response
}

pub(crate) fn icon_image(icon: Icon) -> egui::Image<'static> {
    egui::Image::new(match icon {
        Icon::ChevronRight => egui::include_image!("../assets/phosphor/caret-right.svg"),
        Icon::ChevronDown => egui::include_image!("../assets/phosphor/caret-down.svg"),
        Icon::ChevronLeft => egui::include_image!("../assets/phosphor/caret-left.svg"),
        Icon::Check => egui::include_image!("../assets/phosphor/check.svg"),
        Icon::Copy => egui::include_image!("../assets/phosphor/copy.svg"),
        Icon::Cross => egui::include_image!("../assets/phosphor/x.svg"),
        Icon::Plus => egui::include_image!("../assets/phosphor/plus.svg"),
        Icon::ArrowUp => egui::include_image!("../assets/phosphor/arrow-up.svg"),
        Icon::Stop => egui::include_image!("../assets/phosphor/stop.svg"),
        Icon::Terminal => egui::include_image!("../assets/phosphor/terminal.svg"),
        Icon::Pencil => egui::include_image!("../assets/phosphor/pencil-simple.svg"),
        Icon::File => egui::include_image!("../assets/phosphor/file-text.svg"),
        Icon::Paperclip => egui::include_image!("../assets/phosphor/paperclip.svg"),
        Icon::Search => egui::include_image!("../assets/phosphor/magnifying-glass.svg"),
        Icon::Globe => egui::include_image!("../assets/phosphor/globe-simple.svg"),
        Icon::Sliders => egui::include_image!("../assets/phosphor/sliders-horizontal.svg"),
        Icon::Wrench => egui::include_image!("../assets/phosphor/wrench.svg"),
        Icon::List => egui::include_image!("../assets/phosphor/list-checks.svg"),
        Icon::Alert => egui::include_image!("../assets/phosphor/warning.svg"),
        Icon::Folder => egui::include_image!("../assets/phosphor/folder-simple.svg"),
        Icon::Dots => egui::include_image!("../assets/phosphor/dots-three.svg"),
        Icon::Compose => egui::include_image!("../assets/phosphor/note-pencil.svg"),
        Icon::Shield => egui::include_image!("../assets/phosphor/shield.svg"),
        Icon::ShieldCheck => egui::include_image!("../assets/phosphor/shield-check.svg"),
        Icon::Question => egui::include_image!("../assets/phosphor/question.svg"),
        Icon::Image => egui::include_image!("../assets/phosphor/image.svg"),
        Icon::Download => egui::include_image!("../assets/phosphor/download-simple.svg"),
        Icon::Branch => egui::include_image!("../assets/phosphor/git-branch.svg"),
        Icon::Code => egui::include_image!("../assets/phosphor/code.svg"),
        Icon::Brain => egui::include_image!("../assets/phosphor/brain.svg"),
        Icon::Lightning => egui::include_image!("../assets/phosphor/lightning.svg"),
        Icon::Archive => egui::include_image!("../assets/phosphor/archive.svg"),
        Icon::Queue => egui::include_image!("../assets/phosphor/stack-plus.svg"),
        Icon::Undo => egui::include_image!("../assets/phosphor/arrow-counter-clockwise.svg"),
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

/// Looping status animations redraw at about 30fps, not at the display rate.
const ANIMATION_FRAME: Duration = Duration::from_millis(33);

/// Eases a hover or toggle state from 0 to 1 so fills fade instead of snapping.
pub(crate) fn ease(ui: &Ui, id: egui::Id, on: bool) -> f32 {
    ui.ctx().animate_bool_with_time(id, on, theme::QUICK)
}

fn hand_on_hover(ui: &Ui, response: &Response) {
    if response.hovered() && ui.is_enabled() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

fn focus_ring(ui: &Ui, response: &Response, radius: impl Into<CornerRadius>) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            radius,
            Stroke::new(1.0, theme::ACCENT),
            StrokeKind::Inside,
        );
    }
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
    let hover = ease(ui, response.id.with("hover"), response.hovered());
    let fill = if selected {
        theme::RAISED
    } else {
        Color32::TRANSPARENT.lerp_to_gamma(theme::SURFACE, hover)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS), fill);
    focus_ring(ui, &response, theme::RADIUS);
    let inner = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(8.0, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        add_contents,
    );
    hand_on_hover(ui, &response);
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

/// Quiet tag for states and kinds. Not a full pill: it shares the keycap radius.
pub fn pill(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) -> Response {
    let galley = single_line(
        ui,
        text,
        theme::medium(11.5),
        fg,
        ui.available_width().min(160.0) - 12.0,
    );
    let elided = galley.elided;
    let size = vec2(galley.size().x + 12.0, 20.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS_SM), bg);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, fg);
    if elided {
        response.on_hover_text(text)
    } else {
        response
    }
}

/// Keyboard shortcut drawn as a small keycap.
pub fn keycap(ui: &mut Ui, keys: &str) -> Response {
    let galley =
        ui.painter()
            .layout_no_wrap(keys.to_owned(), theme::medium(11.0), theme::TEXT_MUTED);
    let size = vec2((galley.size().x + 10.0).max(18.0), 18.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    paint_keycap(ui, rect, galley);
    response
}

pub(crate) fn paint_keycap(ui: &Ui, rect: Rect, galley: std::sync::Arc<egui::Galley>) {
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        theme::SURFACE,
        Stroke::new(1.0, theme::BORDER_STRONG),
        StrokeKind::Inside,
    );
    ui.painter().hline(
        rect.x_range().shrink(3.0),
        rect.bottom() - 1.5,
        Stroke::new(1.0, theme::BORDER),
    );
    ui.painter().galley(
        rect.center() - galley.size() / 2.0 - vec2(0.0, 0.5),
        galley,
        theme::TEXT_MUTED,
    );
}

pub fn status_dot(ui: &mut Ui, color: Color32, pulse: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
    if pulse {
        let time = ui.input(|input| input.time) as f32;
        let wave = 0.5 + 0.5 * (time * 2.4).sin();
        ui.painter().circle_filled(
            rect.center(),
            3.0 + 2.0 * wave,
            color.gamma_multiply(0.22 * (1.0 - wave)),
        );
    }
    ui.painter().circle_filled(rect.center(), 3.0, color);
}

/// Indeterminate progress: a short arc that orbits its own track.
pub fn spinner(ui: &mut Ui, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_spinner(ui, rect, color);
    response
}

pub(crate) fn paint_spinner(ui: &Ui, rect: Rect, color: Color32) {
    let time = ui.input(|input| input.time) as f32;
    let radius = rect.width() / 2.0 - 1.0;
    let stroke = (rect.width() / 9.0).clamp(1.25, 2.0);
    ui.painter().circle_stroke(
        rect.center(),
        radius,
        Stroke::new(stroke, color.gamma_multiply(0.2)),
    );
    let start = time * 5.0;
    let points = (0..=20)
        .map(|step| {
            let angle = start + step as f32 / 20.0 * std::f32::consts::FRAC_PI_2 * 1.2;
            rect.center() + radius * vec2(angle.cos(), angle.sin())
        })
        .collect();
    ui.painter()
        .add(Shape::line(points, Stroke::new(stroke, color)));
    ui.ctx().request_repaint_after(ANIMATION_FRAME);
}

/// The Meridian mark turning in place: a globe whose meridian sweeps across
/// it, used while an agent works.
pub fn turning_globe(ui: &mut Ui, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let time = ui.input(|input| input.time) as f32;
    let center = rect.center();
    let radius = size * 0.42;
    let width = (size / 11.0).max(1.25);
    ui.painter().circle_stroke(
        center,
        radius,
        Stroke::new(width, color.gamma_multiply(0.45)),
    );
    for offset in [0.0, std::f32::consts::PI] {
        let phase = (time * 1.6 + offset).rem_euclid(std::f32::consts::TAU);
        let x = phase.cos();
        // Only the meridian on the near side of the globe is drawn bright.
        let front = phase.sin() > 0.0;
        ui.painter().add(Shape::ellipse_stroke(
            center,
            vec2(radius * x.abs(), radius),
            Stroke::new(
                width,
                if front {
                    color
                } else {
                    color.gamma_multiply(0.25)
                },
            ),
        ));
    }
    ui.ctx().request_repaint_after(ANIMATION_FRAME);
    response
}

/// Text with a soft highlight sweeping across it, for live status labels.
pub fn shimmer_text(ui: &mut Ui, text: &str, font: egui::FontId, base: Color32) -> Response {
    let time = ui.input(|input| input.time) as f32;
    let glyphs = text.chars().count() as f32;
    let span = glyphs + 8.0;
    let head = (time * 14.0).rem_euclid(span) - 4.0;
    let mut job = egui::text::LayoutJob::default();
    for (index, glyph) in text.chars().enumerate() {
        let lift = (1.0 - (index as f32 - head).abs() / 4.0).max(0.0);
        let color = base.lerp_to_gamma(theme::TEXT_STRONG, lift * lift);
        job.append(
            glyph.encode_utf8(&mut [0; 4]),
            0.0,
            egui::TextFormat::simple(font.clone(), color),
        );
    }
    ui.ctx().request_repaint_after(ANIMATION_FRAME);
    ui.add(egui::Label::new(job).selectable(false))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

pub(crate) const BUTTON_HEIGHT: f32 = 32.0;

/// Text button with an optional leading icon. Sizes itself to content.
pub fn button(ui: &mut Ui, kind: ButtonKind, leading: Option<Icon>, label: &str) -> Response {
    let (fg, bg, hover_bg, border) = match kind {
        ButtonKind::Primary => (
            theme::ON_PRIMARY,
            theme::PRIMARY,
            theme::PRIMARY_HOVER,
            None,
        ),
        ButtonKind::Secondary => (
            theme::TEXT_STRONG,
            theme::RAISED,
            theme::SURFACE_HOVER,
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
            Some(theme::DANGER.gamma_multiply(0.32)),
        ),
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium(13.0), fg);
    let icon_width = if leading.is_some() {
        ICON_INLINE + 6.0
    } else {
        0.0
    };
    let padding = if leading.is_some() { 10.0 } else { 12.0 };
    let size = vec2(galley.size().x + icon_width + padding + 12.0, BUTTON_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = ease(ui, response.id.with("hover"), response.hovered());
    let fg = if kind == ButtonKind::Ghost {
        fg.lerp_to_gamma(theme::TEXT_STRONG, hover)
    } else {
        fg
    };
    let radius = CornerRadius::same(theme::RADIUS);
    ui.painter().rect(
        rect,
        radius,
        bg.lerp_to_gamma(hover_bg, hover),
        border.map_or(Stroke::NONE, |color| Stroke::new(1.0_f32, color)),
        StrokeKind::Inside,
    );
    if kind == ButtonKind::Secondary {
        // A hairline top highlight gives depth without a glow.
        ui.painter().hline(
            rect.x_range().shrink(6.0),
            rect.top() + 1.5,
            Stroke::new(1.0, Color32::from_white_alpha(10)),
        );
    }
    focus_ring(ui, &response, radius);
    let mut x = rect.left() + padding;
    if let Some(leading) = leading {
        let icon_rect = Rect::from_center_size(
            pos2(x + ICON_INLINE / 2.0, rect.center().y),
            Vec2::splat(ICON_INLINE),
        );
        paint_icon(ui, icon_rect, leading, fg);
        x += icon_width;
    }
    ui.painter()
        .galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    hand_on_hover(ui, &response);
    response
}

fn glyph_size(button: f32) -> f32 {
    if button < 28.0 {
        ICON_INLINE
    } else if button < 36.0 {
        ICON_LABEL
    } else {
        ICON_TOOLBAR
    }
}

/// Square icon-only button.
pub fn icon_button(ui: &mut Ui, icon: Icon, size: f32, tooltip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), tooltip));
    let hover = ease(ui, response.id.with("hover"), response.hovered());
    let radius = CornerRadius::same(if size < 28.0 {
        theme::RADIUS_SM
    } else {
        theme::RADIUS
    });
    ui.painter().rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::SURFACE_HOVER, hover),
    );
    focus_ring(ui, &response, radius);
    let glyph = glyph_size(size);
    paint_icon(
        ui,
        Rect::from_center_size(rect.center(), Vec2::splat(glyph)),
        icon,
        theme::TEXT_MUTED.lerp_to_gamma(theme::TEXT_STRONG, hover),
    );
    hand_on_hover(ui, &response);
    response.on_hover_text(tooltip)
}

/// Whether `id` was copied recently, scheduling the repaint that resets it.
fn recently_copied(ui: &Ui, id: egui::Id) -> bool {
    let now = ui.input(|input| input.time);
    match ui.data(|data| data.get_temp::<f64>(id)) {
        Some(until) if until > now => {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(until - now));
            true
        }
        _ => false,
    }
}

fn copy_on_click(ui: &Ui, id: egui::Id, response: &Response, text: &str) {
    if response.clicked() {
        ui.copy_text(text.to_owned());
        let until = ui.input(|input| input.time) + 1.4;
        ui.data_mut(|data| data.insert_temp(id, until));
        ui.ctx().request_repaint();
    }
}

pub(crate) fn copy_button(
    ui: &mut Ui,
    id: egui::Id,
    size: f32,
    text: &str,
    label: &str,
    feedback: &str,
) -> Response {
    let (icon, tooltip) = if recently_copied(ui, id) {
        (Icon::Check, feedback)
    } else {
        (Icon::Copy, label)
    };
    let response = icon_button(ui, icon, size, tooltip);
    copy_on_click(ui, id, &response, text);
    response
}

/// Copy control with a visible label, for panels with a header row.
pub(crate) fn copy_label_button(
    ui: &mut Ui,
    id: egui::Id,
    text: &str,
    label: &str,
    feedback: &str,
) -> Response {
    let copied = recently_copied(ui, id);
    let (icon, caption, accessible) = if copied {
        (Icon::Check, "Copied", feedback)
    } else {
        (Icon::Copy, "Copy", label)
    };
    let galley =
        ui.painter()
            .layout_no_wrap(caption.to_owned(), theme::medium(12.0), theme::TEXT_MUTED);
    // The width fits the longer caption so the button never shifts.
    let width = ui
        .painter()
        .layout_no_wrap("Copied".to_owned(), theme::medium(12.0), theme::TEXT_MUTED)
        .size()
        .x
        + ICON_INLINE
        + 5.0
        + 16.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), accessible));
    let hover = ease(ui, response.id.with("hover"), response.hovered());
    let radius = CornerRadius::same(theme::RADIUS_SM);
    ui.painter().rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::SURFACE_HOVER, hover),
    );
    focus_ring(ui, &response, radius);
    let color = if copied {
        theme::SUCCESS
    } else {
        theme::TEXT_MUTED.lerp_to_gamma(theme::TEXT_STRONG, hover)
    };
    let content = ICON_INLINE + 5.0 + galley.size().x;
    let left = rect.center().x - content / 2.0;
    paint_icon(
        ui,
        Rect::from_center_size(
            pos2(left + ICON_INLINE / 2.0, rect.center().y),
            Vec2::splat(ICON_INLINE),
        ),
        icon,
        color,
    );
    ui.painter().galley(
        pos2(
            left + ICON_INLINE + 5.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    hand_on_hover(ui, &response);
    copy_on_click(ui, id, &response, text);
    response
}

/// Section label in sentence case, as used in the sidebar.
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .font(theme::medium(12.0))
            .color(theme::TEXT_FAINT),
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
    let width = (size / 11.0).max(1.4);
    painter.circle_stroke(center, radius, Stroke::new(width, theme::ACCENT));
    painter.add(Shape::ellipse_stroke(
        center,
        vec2(radius * 0.42, radius),
        Stroke::new(width, theme::ACCENT_STRONG),
    ));
    painter.circle_filled(
        center + vec2(radius * 0.42, 0.0),
        width * 1.25,
        theme::TEXT_STRONG,
    );
    response
}

/// A row of mutually exclusive options. The highlight slides to the chosen
/// one instead of jumping. Returns the index the user picked, if any.
pub fn segmented(ui: &mut Ui, id: egui::Id, options: &[&str], selected: usize) -> Option<usize> {
    const HEIGHT: f32 = 32.0;
    const INSET: f32 = 3.0;
    let galleys = options
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), theme::medium(12.5), theme::TEXT)
        })
        .collect::<Vec<_>>();
    let segment = galleys
        .iter()
        .map(|galley| galley.size().x + 28.0)
        .fold(0.0, f32::max);
    let (rect, _) = ui.allocate_exact_size(
        vec2(segment * options.len() as f32 + INSET * 2.0, HEIGHT),
        Sense::hover(),
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS),
        theme::CODE,
        Stroke::new(1.0, theme::BORDER),
        StrokeKind::Inside,
    );
    let slot = |index: usize| {
        Rect::from_min_size(
            pos2(
                rect.left() + INSET + segment * index as f32,
                rect.top() + INSET,
            ),
            vec2(segment, HEIGHT - INSET * 2.0),
        )
    };
    let x = ui
        .ctx()
        .animate_value_with_time(id.with("indicator"), slot(selected).left(), 0.22);
    let indicator = Rect::from_min_size(pos2(x, slot(selected).top()), slot(selected).size());
    ui.painter().rect(
        indicator,
        CornerRadius::same(theme::RADIUS - INSET as u8 + 1),
        theme::SURFACE_HOVER,
        Stroke::new(1.0, theme::BORDER_STRONG),
        StrokeKind::Inside,
    );
    ui.painter().hline(
        indicator.x_range().shrink(6.0),
        indicator.top() + 1.5,
        Stroke::new(1.0, Color32::from_white_alpha(10)),
    );
    let mut picked = None;
    for (index, galley) in galleys.into_iter().enumerate() {
        let response = ui.interact(slot(index), id.with(index), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(
                Role::Button,
                ui.is_enabled(),
                index == selected,
                options[index],
            )
        });
        let hover = ease(ui, response.id.with("hover"), response.hovered());
        let active = ease(ui, response.id.with("active"), index == selected);
        let color = theme::TEXT_MUTED
            .lerp_to_gamma(theme::TEXT, hover)
            .lerp_to_gamma(theme::TEXT_STRONG, active);
        ui.painter()
            .galley(slot(index).center() - galley.size() / 2.0, galley, color);
        focus_ring(ui, &response, theme::RADIUS - INSET as u8);
        hand_on_hover(ui, &response);
        if response.clicked() && index != selected {
            picked = Some(index);
        }
    }
    picked
}

/// Floating surface for menus and popovers.
pub fn menu_frame() -> Frame {
    Frame::new()
        .fill(theme::RAISED)
        .stroke(Stroke::new(1.0_f32, theme::BORDER_STRONG))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::same(4))
        .shadow(theme::popup_shadow())
}

/// One action row in a menu: optional icon and a label.
pub fn menu_item(ui: &mut Ui, icon: Option<Icon>, label: &str, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = ease(
        ui,
        response.id.with("hover"),
        response.hovered() || response.has_focus(),
    );
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS),
        Color32::TRANSPARENT.lerp_to_gamma(theme::SURFACE_HOVER, hover),
    );
    let mut x = rect.left() + 10.0;
    if let Some(icon) = icon {
        paint_icon(
            ui,
            Rect::from_center_size(
                pos2(x + ICON_INLINE / 2.0, rect.center().y),
                Vec2::splat(ICON_INLINE),
            ),
            icon,
            theme::TEXT_MUTED.lerp_to_gamma(color, hover),
        );
        x += ICON_INLINE + 10.0;
    }
    ui.painter().text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::body(13.0),
        color,
    );
    hand_on_hover(ui, &response);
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
            target = icon_button(ui, Icon::Paperclip, 32.0, "Attach files").rect;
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
        assert_eq!(target.size(), Vec2::splat(32.0));
        assert_eq!(glyph.size(), Vec2::splat(16.0));
        assert_eq!(glyph.center(), target.center());
    }

    #[test]
    fn icons_rasterize_at_the_painted_size_without_clipping() {
        let icons = [
            Icon::ChevronRight,
            Icon::ChevronDown,
            Icon::ChevronLeft,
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
            Icon::ShieldCheck,
            Icon::Question,
            Icon::Image,
            Icon::Download,
            Icon::Branch,
            Icon::Code,
            Icon::Brain,
            Icon::Lightning,
            Icon::Archive,
            Icon::Queue,
            Icon::Undo,
        ];
        for scale in [1.0, 2.0] {
            let ctx = egui::Context::default();
            egui_extras::install_image_loaders(&ctx);
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 200.0))),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let sizes = [12.0, 14.0, 16.0, 18.0];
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
    fn segmented_controls_pick_with_the_pointer_and_slide_their_indicator() {
        use egui_kittest::kittest::Queryable;

        let mut styled = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(400.0, 80.0))
            .build_ui_state(
                move |ui, selected: &mut usize| {
                    if !styled {
                        theme::install(ui.ctx());
                        styled = true;
                        ui.ctx().request_discard("installing fonts");
                        return;
                    }
                    let id = ui.make_persistent_id("segments");
                    if let Some(index) = segmented(ui, id, &["One", "Two"], *selected) {
                        *selected = index;
                    }
                },
                0,
            );
        harness.get_by_label("Two").click();
        harness.run();
        assert_eq!(*harness.state(), 1);
        harness.get_by_label("Two").click();
        harness.run();
        assert_eq!(
            *harness.state(),
            1,
            "the current option is not picked again"
        );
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
