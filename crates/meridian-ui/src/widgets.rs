//! Small widgets shared by the views. Icons use bundled Phosphor vectors.

use crate::theme;
use egui::emath::GuiRounding;
use egui::text::LayoutJob;
use egui::{
    Align2, Color32, CornerRadius, Frame, Margin, Pos2, Rect, Response, RichText, Role, Sense,
    Shape, Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, WidgetText, pos2, vec2,
};
use egui_extras::syntax_highlighting::highlight;
use std::time::Duration;

/// The highlighter language for a file path, from its extension.
pub fn code_language(path: &str) -> Option<&str> {
    std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
}

/// Code in the Meridian syntax palette, or in `color` when the language is
/// unknown. Highlighting only contributes color; the caller picks the font.
pub fn code_job(
    ui: &Ui,
    text: &str,
    language: Option<&str>,
    font: egui::FontId,
    color: Color32,
) -> LayoutJob {
    let Some(language) = language.filter(|_| !text.trim().is_empty()) else {
        return LayoutJob::simple(text.to_owned(), font, color, f32::INFINITY);
    };
    let mut job = highlight(
        ui.ctx(),
        ui.style(),
        &theme::code_theme(font.clone()),
        text,
        language,
    );
    for section in &mut job.sections {
        section.format.font_id = font.clone();
        // egui renders languages it cannot parse as one gray run.
        if matches!(
            section.format.color,
            Color32::LIGHT_GRAY | Color32::DARK_GRAY
        ) {
            section.format.color = color;
        }
    }
    job
}

/// Consumes plain Enter presses, reporting whether any were consumed.
///
/// `InputState::consume_key` matches modifiers logically, so a plain-Enter
/// pattern also eats Shift+Enter, the shortcut multiline editors rebind to
/// newline insertion. This consumes Enter only when no modifiers are held,
/// leaving Shift+Enter and Cmd+Enter for the widgets they belong to.
pub fn consume_plain_enter(input: &mut egui::InputState) -> bool {
    let mut consumed = false;
    input.events.retain(|event| {
        let plain = matches!(
            event,
            egui::Event::Key {
                key: egui::Key::Enter,
                pressed: true,
                modifiers,
                ..
            } if modifiers.is_none()
        );
        consumed |= plain;
        !plain
    });
    consumed
}

pub fn input_bar() -> Frame {
    Frame::new()
        .fill(theme::code())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(10, 4))
}

pub fn bar_text<'a>(value: &'a mut String, hint: &str) -> TextEdit<'a> {
    TextEdit::singleline(value)
        .frame(Frame::NONE)
        .margin(Margin::ZERO)
        .font(theme::body(13.0))
        .hint_text(RichText::new(hint).color(theme::text_muted()))
        .min_size(vec2(0.0, 24.0))
        .align(Align2::LEFT_CENTER)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    ChevronRight,
    ChevronDown,
    ChevronUp,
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
    LockKeyhole,
    Question,
    Image,
    Download,
    Branch,
    Code,
    Brain,
    Lightning,
    Steer,
    Archive,
    Queue,
    Undo,
    Command,
    Trash,
    Gear,
    Palette,
    Sun,
    Moon,
    Monitor,
    Robot,
    PullRequest,
    Refresh,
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
        Icon::ChevronUp => egui::include_image!("../assets/phosphor/caret-up.svg"),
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
        Icon::LockKeyhole => egui::include_image!("../assets/phosphor/lock-keyhole.svg"),
        Icon::Question => egui::include_image!("../assets/phosphor/question.svg"),
        Icon::Image => egui::include_image!("../assets/phosphor/image.svg"),
        Icon::Download => egui::include_image!("../assets/phosphor/download-simple.svg"),
        Icon::Branch => egui::include_image!("../assets/phosphor/git-branch.svg"),
        Icon::Code => egui::include_image!("../assets/phosphor/code.svg"),
        Icon::Brain => egui::include_image!("../assets/phosphor/brain.svg"),
        Icon::Lightning => egui::include_image!("../assets/phosphor/lightning.svg"),
        Icon::Steer => egui::include_image!("../assets/phosphor/arrow-bend-up-right.svg"),
        Icon::Archive => egui::include_image!("../assets/phosphor/archive.svg"),
        Icon::Queue => egui::include_image!("../assets/phosphor/stack-plus.svg"),
        Icon::Undo => egui::include_image!("../assets/phosphor/arrow-counter-clockwise.svg"),
        Icon::Command => egui::include_image!("../assets/phosphor/command.svg"),
        Icon::Trash => egui::include_image!("../assets/phosphor/trash.svg"),
        Icon::Gear => egui::include_image!("../assets/phosphor/gear-six.svg"),
        Icon::Palette => egui::include_image!("../assets/phosphor/palette.svg"),
        Icon::Sun => egui::include_image!("../assets/phosphor/sun.svg"),
        Icon::Moon => egui::include_image!("../assets/phosphor/moon.svg"),
        Icon::Monitor => egui::include_image!("../assets/phosphor/monitor.svg"),
        Icon::Robot => egui::include_image!("../assets/phosphor/robot.svg"),
        Icon::PullRequest => egui::include_image!("../assets/phosphor/git-pull-request.svg"),
        Icon::Refresh => egui::include_image!("../assets/phosphor/arrow-clockwise.svg"),
    })
}

pub fn paint_icon(ui: &Ui, rect: Rect, icon: Icon, color: Color32) {
    icon_image(icon).tint(color).paint_at(ui, rect);
}

/// Height of every attachment tile. Images are square at this size and file
/// cards share it, so a mixed row stays even.
pub(crate) const ATTACHMENT_TILE: f32 = 56.0;
/// Gap between tiles in a row and between wrapped rows.
pub(crate) const ATTACHMENT_GAP: f32 = 8.0;
/// Room the remove badge needs beyond a tile's top and right edges.
pub(crate) const REMOVE_BADGE_OVERHANG: f32 = 8.0;
pub(crate) const CARD_MAX_WIDTH: f32 = 240.0;
const CARD_MIN_WIDTH: f32 = 148.0;
const CARD_PADDING: f32 = 8.0;
const CARD_WELL: f32 = 40.0;
const CARD_GAP: f32 = 10.0;
const CARD_TRAILING: f32 = 14.0;
const REMOVE_BADGE: f32 = 20.0;

/// What an attachment tile shows.
pub(crate) enum TileArt<'a> {
    Thumbnail(&'a egui::TextureHandle),
    /// An image whose thumbnail is still decoding. It keeps the square shape
    /// so the row does not shift when the thumbnail arrives.
    PendingImage,
    Icon(Icon),
}

pub(crate) fn attachment_row(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 0.0),
        egui::Layout::left_to_right(egui::Align::Min).with_main_wrap(true),
        |ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(ATTACHMENT_GAP);
            contents(ui);
        },
    );
}

/// One attachment in a draft or a sent message. Images show a square
/// thumbnail; other files show a card with their name, kind and size.
///
/// Call it directly in an `attachment_row`, not inside a child scope such
/// as `push_id`: a child only spans what is left of the current row, so the
/// tile would shrink there instead of wrapping. `id` keeps hover, focus and
/// the remove badge attached to the same file when others are removed.
pub(crate) fn attachment_tile(
    ui: &mut Ui,
    id: egui::Id,
    name: &str,
    detail: &str,
    art: TileArt<'_>,
) -> Response {
    let row = ui.max_rect().width().max(0.0);
    let response = match art {
        TileArt::Icon(icon) => file_card(ui, id, name, detail, icon, row),
        TileArt::Thumbnail(texture) => image_tile(ui, id, name, Some(texture), row),
        TileArt::PendingImage => image_tile(ui, id, name, None, row),
    };
    response.widget_info(|| {
        WidgetInfo::labeled(Role::Button, ui.is_enabled(), format!("Preview {name}"))
    });
    hand_on_hover(ui, &response);
    response
}

/// Width `attachment_tile` takes in a row `row` points wide.
pub(crate) fn attachment_tile_width(
    ui: &Ui,
    name: &str,
    detail: &str,
    art: &TileArt<'_>,
    row: f32,
) -> f32 {
    let row = row.max(0.0);
    match art {
        TileArt::Icon(_) => {
            let (name, detail) = card_text(ui, name, detail, row);
            card_width(&name, &detail, row)
        }
        TileArt::Thumbnail(_) | TileArt::PendingImage => ATTACHMENT_TILE.min(row),
    }
}

/// Width of the widest line that tiles this wide make in an
/// `attachment_row` `row` points wide. It follows egui's rule: a tile moves
/// to a new line when it does not fit in what is left of the current one.
pub(crate) fn wrapped_width(widths: impl IntoIterator<Item = f32>, row: f32) -> f32 {
    let mut widest = 0.0_f32;
    let mut line = None;
    for width in widths {
        let next = match line {
            Some(line) if line + ATTACHMENT_GAP + width <= row => line + ATTACHMENT_GAP + width,
            _ => width,
        };
        widest = widest.max(next);
        line = Some(next);
    }
    if line.is_none() {
        return 0.0;
    }
    // Half a point of slack absorbs float error in egui's absolute cursor
    // positions, which would otherwise wrap a line that fits exactly.
    (widest + 0.5).min(row.max(0.0))
}

fn card_text(
    ui: &Ui,
    name: &str,
    detail: &str,
    row: f32,
) -> (std::sync::Arc<egui::Galley>, std::sync::Arc<egui::Galley>) {
    let width = row.min(CARD_MAX_WIDTH) - CARD_PADDING - CARD_WELL - CARD_GAP - CARD_TRAILING;
    (
        single_line(ui, name, theme::medium(13.0), theme::text_strong(), width),
        single_line(ui, detail, theme::body(12.0), theme::text_faint(), width),
    )
}

fn card_width(name: &egui::Galley, detail: &egui::Galley, row: f32) -> f32 {
    let text = name.size().x.max(detail.size().x);
    (CARD_PADDING + CARD_WELL + CARD_GAP + text + CARD_TRAILING)
        .ceil()
        .clamp(CARD_MIN_WIDTH, CARD_MAX_WIDTH)
        .min(row)
}

fn allocate_tile(ui: &mut Ui, id: egui::Id, size: Vec2) -> Response {
    let (_, rect) = ui.allocate_space(size);
    let rect = ui.layout().align_size_within_rect(size, rect);
    ui.interact(rect, id, Sense::click())
}

fn tile_border(hover: f32) -> Stroke {
    Stroke::new(
        1.0,
        theme::border_strong().lerp_to_gamma(theme::text_faint(), hover * 0.6),
    )
}

fn image_tile(
    ui: &mut Ui,
    id: egui::Id,
    name: &str,
    texture: Option<&egui::TextureHandle>,
    row: f32,
) -> Response {
    let response = allocate_tile(ui, id, Vec2::splat(ATTACHMENT_TILE.min(row)));
    let rect = response.rect;
    if ui.is_rect_visible(rect) {
        let hover = ease(ui, response.id.with("hover"), response.hovered());
        let radius = CornerRadius::same(theme::RADIUS_LG);
        ui.painter().rect_filled(rect, radius, theme::raised());
        match texture {
            // Inset by the border so the image's antialiased edge stays
            // inside the tile and under its hairline.
            Some(texture) => {
                let inner = rect.shrink(1.0);
                egui::Image::new(texture)
                    .uv(cover_uv(texture.size_vec2(), inner.size()))
                    .corner_radius(theme::RADIUS_LG - 1)
                    .paint_at(ui, inner);
            }
            None => paint_icon(
                ui,
                Rect::from_center_size(rect.center(), Vec2::splat(ICON_TOOLBAR)),
                Icon::Image,
                theme::text_faint(),
            ),
        }
        ui.painter()
            .rect_stroke(rect, radius, tile_border(hover), StrokeKind::Inside);
        focus_ring(ui, &response, theme::RADIUS_LG);
    }
    response.on_hover_text(name)
}

fn file_card(
    ui: &mut Ui,
    id: egui::Id,
    name: &str,
    detail: &str,
    icon: Icon,
    row: f32,
) -> Response {
    let (name_text, detail_text) = card_text(ui, name, detail, row);
    let elided = name_text.elided;
    let width = card_width(&name_text, &detail_text, row);
    let response = allocate_tile(ui, id, vec2(width, ATTACHMENT_TILE));
    let rect = response.rect;
    if ui.is_rect_visible(rect) {
        let hover = ease(ui, response.id.with("hover"), response.hovered());
        let radius = CornerRadius::same(theme::RADIUS_LG);
        ui.painter().rect(
            rect,
            radius,
            theme::raised().lerp_to_gamma(theme::surface_hover(), hover),
            tile_border(hover),
            StrokeKind::Inside,
        );
        // The same hairline top highlight as secondary buttons.
        ui.painter().hline(
            rect.x_range().shrink(10.0),
            rect.top() + 1.5,
            Stroke::new(1.0, Color32::from_white_alpha(10)),
        );
        let well = Rect::from_min_size(
            pos2(
                rect.left() + CARD_PADDING,
                rect.center().y - CARD_WELL / 2.0,
            ),
            Vec2::splat(CARD_WELL),
        );
        ui.painter().rect(
            well,
            CornerRadius::same(theme::RADIUS_SM),
            theme::surface(),
            Stroke::new(1.0, theme::border()),
            StrokeKind::Inside,
        );
        paint_icon(
            ui,
            Rect::from_center_size(well.center(), Vec2::splat(ICON_TOOLBAR)),
            icon,
            theme::text_muted().lerp_to_gamma(theme::text(), hover),
        );
        let painter = ui.painter_at(rect);
        let gap = 2.0;
        let top = rect.center().y - (name_text.size().y + gap + detail_text.size().y) / 2.0;
        let left = well.right() + CARD_GAP;
        let detail_top = top + name_text.size().y + gap;
        painter.galley(pos2(left, top), name_text, theme::text_strong());
        painter.galley(pos2(left, detail_top), detail_text, theme::text_faint());
        focus_ring(ui, &response, theme::RADIUS_LG);
    }
    if elided {
        response.on_hover_text(name)
    } else {
        response
    }
}

/// Texture coordinates that crop an `image` to fill `frame`, keeping its
/// center (CSS `object-fit: cover`).
fn cover_uv(image: Vec2, frame: Vec2) -> Rect {
    let full = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    if image.min_elem() <= 0.0 || frame.min_elem() <= 0.0 {
        return full;
    }
    let scale = (frame.x / image.x).max(frame.y / image.y);
    let visible = frame / scale / image;
    Rect::from_center_size(full.center(), visible.min(Vec2::splat(1.0)))
}

/// Corner control that removes an attachment. It fades in while its tile or
/// the badge is hovered or focused, and sits on the tile's corner so it never
/// covers the thumbnail or the file name.
pub(crate) fn remove_badge(ui: &mut Ui, tile: &Response, label: &str) -> Response {
    let center = pos2(tile.rect.right() - 4.0, tile.rect.top() + 4.0);
    let target = Rect::from_center_size(center, Vec2::splat(REMOVE_BADGE + 4.0));
    let response = ui.interact(target, tile.id.with("remove"), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let shown = tile.contains_pointer()
        || tile.has_focus()
        || response.contains_pointer()
        || response.has_focus();
    let reveal = ease(ui, response.id.with("reveal"), shown);
    if reveal > 0.0 && ui.is_rect_visible(target) {
        let hover = ease(ui, response.id.with("hover"), response.hovered());
        let radius = REMOVE_BADGE / 2.0;
        let painter = ui.painter();
        painter.circle_filled(
            center + vec2(0.0, 1.0),
            radius + 1.0,
            theme::shadow(80).gamma_multiply(reveal),
        );
        painter.circle(
            center,
            radius,
            theme::surface_hover()
                .lerp_to_gamma(theme::border_strong(), hover)
                .gamma_multiply(reveal),
            Stroke::new(
                1.0,
                theme::border_strong()
                    .lerp_to_gamma(theme::text_faint(), hover)
                    .gamma_multiply(reveal),
            ),
        );
        paint_icon(
            ui,
            Rect::from_center_size(center, Vec2::splat(ICON_INDICATOR)),
            Icon::Cross,
            theme::text_muted()
                .lerp_to_gamma(theme::text_strong(), hover)
                .gamma_multiply(reveal),
        );
        if response.has_focus() {
            painter.circle_stroke(center, radius + 2.0, Stroke::new(1.0, theme::accent()));
        }
    }
    hand_on_hover(ui, &response);
    response.on_hover_text(label)
}

/// Square placeholder shown while a pasted image is being prepared.
pub(crate) fn preparing_tile(ui: &mut Ui, label: &str) -> Response {
    let side = ATTACHMENT_TILE.min(ui.max_rect().width().max(0.0));
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::ProgressIndicator, true, label));
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CornerRadius::same(theme::RADIUS_LG),
            theme::raised(),
            tile_border(0.0),
            StrokeKind::Inside,
        );
        paint_spinner(
            ui,
            Rect::from_center_size(rect.center(), Vec2::splat(ICON_LABEL)),
            theme::text_muted(),
        );
    }
    response.on_hover_text(label)
}

/// Looping status animations redraw at about 30fps, not at the display rate.
const ANIMATION_FRAME: Duration = Duration::from_millis(33);

/// Work that answers sooner than this changes nothing on screen.
const BUSY_DELAY: f64 = 0.25;

/// Whether work that has been `active` since it started has run long enough
/// to show as progress. A quick round trip answers first, so the content and
/// controls it would cover never blink. Schedules the one repaint that
/// reveals the progress, rather than repainting until then.
pub(crate) fn busy(ui: &Ui, id: egui::Id, active: bool) -> bool {
    let context = ui.ctx();
    if !active {
        context.data_mut(|data| data.remove::<(f64, u64)>(id));
        return false;
    }
    let now = context.input(|input| input.time);
    let pass = context.cumulative_pass_nr();
    let since = context.data_mut(|data| {
        let (since, seen) = data.get_temp_mut_or(id, (now, pass));
        // Not drawn on the last pass: it was closed and opened again.
        if *seen + 1 < pass {
            *since = now;
        }
        *seen = pass;
        *since
    });
    let left = BUSY_DELAY - (now - since);
    if left > 0.0 {
        context.request_repaint_after(Duration::from_secs_f64(left));
        false
    } else {
        true
    }
}

/// Area sizes as a pass begins.
///
/// egui places an area from the size it had at the end of the last pass. An
/// area pinned by any point but its top-left corner, such as a centered
/// dialog, a menu that opens upward or the toast stack, is therefore painted
/// off by part of any change in its size, then jumps into place a frame later.
pub(crate) struct AreaSizes(Vec<(egui::Id, Vec2)>);

impl AreaSizes {
    pub(crate) fn capture(context: &egui::Context) -> Self {
        Self(context.memory(|memory| {
            memory
                .layer_ids()
                .filter_map(|layer| Some((layer.id, memory.area_rect(layer.id)?.size())))
                .collect()
        }))
    }

    /// Redoes the pass before anything is painted when an area changed size
    /// during it, so every area is placed from the size it is drawn at.
    pub(crate) fn settle(self, context: &egui::Context) {
        let resized = self.0.iter().any(|(id, before)| {
            let placed = context
                .data_mut(|data| data.remove_temp::<Vec2>(id.with(PRESIZED)))
                .unwrap_or(*before);
            context
                .memory(|memory| memory.area_rect(*id))
                .is_some_and(|after| (after.size() - placed).abs().max_elem() > 0.5)
        });
        if resized {
            context.request_discard("an area changed size");
        }
    }
}

/// Throws this pass away and lays the frame out again before anything is
/// painted. egui runs a bounded number of passes per frame; when this pass is
/// already the last one, the next frame is requested instead, so a layout that
/// was placed from a stale size never stays on screen.
pub(crate) fn redo_pass(context: &egui::Context, reason: &'static str) {
    context.request_discard(reason);
    if !context.will_discard() {
        context.request_repaint();
    }
}

const PRESIZED: &str = "presized";

/// Places an anchored area from the size it is about to be drawn at.
///
/// An area that animates its own size knows that size before egui lays it
/// out. Handing it over ahead puts the area in place on the very pass the
/// size changes, and tells [`AreaSizes`] the change needs no second pass.
pub(crate) fn presize_area(context: &egui::Context, layer: egui::LayerId, size: Vec2) {
    if let Some(mut state) = egui::AreaState::load(context, layer.id) {
        state.size = Some(size);
        context.memory_mut(|memory| memory.areas_mut().set_state(layer, state));
    }
    context.data_mut(|data| data.insert_temp(layer.id.with(PRESIZED), size));
}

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
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
}

/// Clickable row background with hover feedback, returning the click
/// response. Content is laid out by `add_contents` inside the row, which
/// learns whether the pointer is over the row, including over its children.
pub fn row<R>(
    ui: &mut Ui,
    selected: bool,
    height: f32,
    label: &str,
    add_contents: impl FnOnce(&mut Ui, bool) -> R,
) -> (Response, R) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hovered = ui.is_enabled() && ui.rect_contains_pointer(rect);
    let hover = ease(ui, response.id.with("hover"), hovered);
    let fill = if selected {
        theme::surface_hover()
    } else {
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface(), hover)
    };
    // Rows sit flush on the grid; the plate leaves a hairline between them.
    let plate = rect.shrink2(vec2(0.0, 1.0));
    ui.painter()
        .rect_filled(plate, CornerRadius::same(theme::RADIUS), fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            plate,
            CornerRadius::same(theme::RADIUS),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let inner = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(ROW_INSET, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| add_contents(ui, hovered),
    );
    hand_on_hover(ui, &response);
    (response, inner.inner)
}

/// Horizontal padding inside a [`row`], shared by its leading glyph and its
/// trailing text.
pub(crate) const ROW_INSET: f32 = 8.0;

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
/// A centered modal dialog on the raised surface.
pub(crate) fn dialog(id: &str) -> egui::Modal {
    egui::Modal::new(egui::Id::unique(id)).frame(
        Frame::new()
            .fill(theme::raised())
            .stroke(Stroke::new(1.0, theme::border_strong()))
            .corner_radius(theme::RADIUS_XL)
            .inner_margin(Margin::same(24))
            .shadow(egui::epaint::Shadow {
                offset: [0, 16],
                blur: 48,
                spread: 0,
                color: theme::shadow(120),
            }),
    )
}

/// Icon, title and close button across the top of a [`dialog`]. Returns
/// whether the close button was clicked.
pub(crate) fn dialog_header(
    ui: &mut Ui,
    icon: Icon,
    title: &str,
    close_label: &str,
    can_close: bool,
) -> bool {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        self::icon(ui, icon, ICON_LABEL, theme::text_muted());
        ui.label(
            RichText::new(title)
                .font(theme::medium(17.0))
                .color(theme::text_strong()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(can_close, |ui| {
                icon_button(ui, Icon::Cross, 28.0, close_label)
            })
            .inner
            .clicked()
        })
        .inner
    })
    .inner
}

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

/// Keyboard shortcut drawn as a small keycap, such as "⌘N" or "⇧ ↵".
pub fn keycap(ui: &mut Ui, keys: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(keycap_size(ui, keys), Sense::hover());
    paint_keycap(ui, rect, keys);
    response
}

pub(crate) fn keycap_size(ui: &Ui, keys: &str) -> Vec2 {
    vec2((key_parts(ui, keys).1 + 10.0).max(18.0).ceil(), 18.0)
}

pub(crate) fn paint_keycap(ui: &Ui, rect: Rect, keys: &str) {
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        theme::surface(),
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
    ui.painter().hline(
        rect.x_range().shrink(3.0),
        rect.bottom() - 1.5,
        Stroke::new(1.0, theme::border()),
    );
    let (parts, width) = key_parts(ui, keys);
    let ppp = ui.pixels_per_point();
    let y = rect.center().y - 0.5;
    let mut x = rect.center().x - width / 2.0;
    for part in parts {
        match part {
            KeyPart::Command => {
                // Centered on the caps, which sit half a point below the line box.
                let min = pos2(x, y + 0.5 - COMMAND_GLYPH / 2.0).round_to_pixels(ppp);
                paint_icon(
                    ui,
                    Rect::from_min_size(min, Vec2::splat(COMMAND_GLYPH)),
                    Icon::Command,
                    theme::text_muted(),
                );
                x += COMMAND_GLYPH + COMMAND_GAP;
            }
            KeyPart::Text(galley) => {
                let advance = galley.size().x;
                ui.painter().galley(
                    pos2(x, y - galley.size().y / 2.0),
                    galley,
                    theme::text_muted(),
                );
                x += advance;
            }
        }
    }
}

/// Geist has no ⌘, and the fallback font's glyph fills its whole em box so
/// it touches the next key. The command key is drawn as the Phosphor glyph
/// instead; at this size its ink matches the cap height of the keycap text.
const COMMAND_GLYPH: f32 = 11.0;
/// The glyph's own margin plus the next letter's side bearing already leave
/// about 2pt of ink gap, so the boxes overlap slightly.
const COMMAND_GAP: f32 = -0.5;

enum KeyPart {
    Command,
    Text(std::sync::Arc<egui::Galley>),
}

fn key_parts(ui: &Ui, keys: &str) -> (Vec<KeyPart>, f32) {
    let mut parts = vec![];
    let mut width = 0.0;
    for (index, text) in keys.split('⌘').enumerate() {
        if index > 0 {
            parts.push(KeyPart::Command);
            width += COMMAND_GLYPH;
        }
        if !text.is_empty() {
            if index > 0 {
                width += COMMAND_GAP;
            }
            let galley = ui.painter().layout_no_wrap(
                text.to_owned(),
                theme::medium(11.0),
                theme::text_muted(),
            );
            width += galley.size().x;
            parts.push(KeyPart::Text(galley));
        }
    }
    (parts, width)
}

/// Hover text that ends in keycaps, for controls with a shortcut.
pub(crate) fn shortcut_tooltip(ui: &mut Ui, text: &str, shortcuts: &[&str]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(text);
        for (index, keys) in shortcuts.iter().enumerate() {
            if index > 0 {
                ui.label("or");
            }
            keycap(ui, keys);
        }
    });
}

/// A 3pt status dot centered on `center`, optionally with a slow halo.
pub(crate) fn paint_status_dot(ui: &Ui, center: egui::Pos2, color: Color32, pulse: bool) {
    if pulse {
        let time = ui.input(|input| input.time) as f32;
        let wave = 0.5 + 0.5 * (time * 2.4).sin();
        ui.painter().circle_filled(
            center,
            3.0 + 2.0 * wave,
            color.gamma_multiply(0.22 * (1.0 - wave)),
        );
    }
    ui.painter().circle_filled(center, 3.0, color);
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

/// Where a looping status animation is: seconds since it first appeared, the
/// way a CSS animation counts from when its element mounts, and whether it
/// holds still because the system asks for reduced motion.
#[derive(Clone, Copy, Debug)]
pub struct LiveClock {
    seconds: f64,
    still: bool,
}

/// The clock of the live animation `id`, started the first frame it is read.
pub fn live_clock(ui: &Ui, id: egui::Id) -> LiveClock {
    let now = ui.input(|input| input.time);
    let start = ui.data_mut(|data| *data.get_temp_mut_or_insert_with(id, || now));
    LiveClock {
        seconds: now - start,
        still: reduce_motion(),
    }
}

#[cfg(target_os = "macos")]
fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[cfg(not(target_os = "macos"))]
fn reduce_motion() -> bool {
    false
}

/// Pixel-grid loaders adapted from Beautiful UI's Loading State
/// (https://beautifului.dev, MIT License, Copyright (c) Shane Levine).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelLoader {
    /// Square cells under a chevron wavefront driving right. The cycle is
    /// shorter than the sweep, so two fronts are always in flight.
    Drive,
    /// The Drive wavefront on round cells.
    Dots,
    /// A comet lapping the grid's edge around an unlit center.
    Orbit,
}

/// Cell start delays in milliseconds, row by row: `(column + |row − 1|) × 90`
/// puts the middle row ahead of the outer two.
const CHEVRON_DELAYS: [Option<u16>; 9] = [
    Some(90),
    Some(180),
    Some(270),
    Some(0),
    Some(90),
    Some(180),
    Some(90),
    Some(180),
    Some(270),
];
/// Clockwise from the top-left corner, 110ms apart.
const ORBIT_DELAYS: [Option<u16>; 9] = [
    Some(0),
    Some(110),
    Some(220),
    Some(770),
    None,
    Some(330),
    Some(660),
    Some(550),
    Some(440),
];
const PIXEL_CELL: f32 = 4.0;
const PIXEL_GAP: f32 = 1.5;
/// Side of the 3×3 pixel grid.
pub const PIXEL_GRID: f32 = 3.0 * PIXEL_CELL + 2.0 * PIXEL_GAP;

impl PixelLoader {
    fn delays(self) -> &'static [Option<u16>; 9] {
        match self {
            Self::Drive | Self::Dots => &CHEVRON_DELAYS,
            Self::Orbit => &ORBIT_DELAYS,
        }
    }

    /// Milliseconds per `pixel-on` cycle.
    fn cycle(self) -> f64 {
        match self {
            Self::Drive | Self::Dots => 650.0,
            Self::Orbit => 950.0,
        }
    }
}

/// Opacity of a pixel-grid cell `millis` after the loader appeared, from the
/// `pixel-on` keyframes: resting at 0.15, fully lit from 18% to 42% of the
/// cycle, resting again from 62%, easing in and out of each step. A cell
/// rests before its delay and under reduced motion; unused cells stay unlit.
fn pixel_opacity(delay: Option<u16>, cycle: f64, millis: f64, still: bool) -> f32 {
    const REST: f32 = 0.15;
    let Some(delay) = delay else {
        return 0.07;
    };
    let local = millis - f64::from(delay);
    if still || local < 0.0 {
        return REST;
    }
    let progress = (local % cycle / cycle) as f32;
    if progress < 0.18 {
        REST + (1.0 - REST) * ease_in_out(progress / 0.18)
    } else if progress < 0.42 {
        1.0
    } else if progress < 0.62 {
        1.0 - (1.0 - REST) * ease_in_out((progress - 0.42) / 0.2)
    } else {
        REST
    }
}

/// CSS `ease-in-out`, `cubic-bezier(0.42, 0, 0.58, 1)`, at time `x` in 0..=1.
fn ease_in_out(x: f32) -> f32 {
    // The curve's x(s) = 1.26s − 0.78s² + 0.52s³ has slope ≥ 0.87 on 0..=1,
    // so Newton's method from s = x lands within f32 precision in three steps.
    let mut s = x;
    for _ in 0..3 {
        s -= (((0.52 * s - 0.78) * s + 1.26) * s - x) / ((1.56 * s - 1.56) * s + 1.26);
    }
    s * s * (3.0 - 2.0 * s)
}

/// Paints a pixel-grid loader centered on `center`, redrawing while it is on
/// screen and moving.
pub fn paint_pixel_loader(
    ui: &Ui,
    center: Pos2,
    loader: PixelLoader,
    color: Color32,
    clock: LiveClock,
) {
    let grid = Rect::from_center_size(center, Vec2::splat(PIXEL_GRID));
    if !ui.is_rect_visible(grid) {
        return;
    }
    let pixels_per_point = ui.pixels_per_point();
    let millis = clock.seconds * 1_000.0;
    for (index, delay) in loader.delays().iter().enumerate() {
        let offset = vec2((index % 3) as f32, (index / 3) as f32) * (PIXEL_CELL + PIXEL_GAP);
        // Cells snap to physical pixels so their edges stay crisp at 1×.
        let cell = Rect::from_min_size(
            (grid.min + offset).round_to_pixels(pixels_per_point),
            Vec2::splat(PIXEL_CELL),
        );
        let fill = color.gamma_multiply(pixel_opacity(*delay, loader.cycle(), millis, clock.still));
        if loader == PixelLoader::Dots {
            ui.painter()
                .circle_filled(cell.center(), PIXEL_CELL / 2.0, fill);
        } else {
            ui.painter().rect_filled(cell, CornerRadius::same(1), fill);
        }
    }
    if !clock.still {
        ui.ctx().request_repaint_after(ANIMATION_FRAME);
    }
}

const SHIMMER_CYCLE: f64 = 1.4;
/// Where the shimmer gradient bends, as fractions of its image.
const SHIMMER_STOPS: [f32; 3] = [0.35, 0.5, 0.65];

/// How far the shimmer is through its cycle. Under reduced motion it rests
/// where CSS leaves it, at `background-position: 0%`.
fn shimmer_progress(clock: LiveClock) -> f32 {
    if clock.still {
        0.75
    } else {
        (clock.seconds.rem_euclid(SHIMMER_CYCLE) / SHIMMER_CYCLE) as f32
    }
}

/// The fraction of the shimmer image under `x` on a `width`-wide label. CSS
/// `shimmer-text` sizes the image at 200% and slides it from
/// `background-position: 150%` to `-50%`, repeating every two widths.
fn shimmer_stop(x: f32, width: f32, progress: f32) -> f32 {
    (x / (2.0 * width) + 0.75 - progress).rem_euclid(1.0)
}

/// `linear-gradient(90deg, base 35%, highlight 50%, base 65%)` at `stop`.
fn shimmer_color(stop: f32, base: Color32, highlight: Color32) -> Color32 {
    base.lerp_to_gamma(highlight, (1.0 - (stop - 0.5).abs() / 0.15).max(0.0))
}

/// Text with a highlight sweeping across it, for live status labels: the
/// `shimmer-text` animation from Beautiful UI's Loading State.
pub fn shimmer_text(
    ui: &mut Ui,
    text: &str,
    font: egui::FontId,
    base: Color32,
    clock: LiveClock,
) -> Response {
    // A single color keeps the layout cached between frames; the sweep is
    // painted onto a copy of the glyph mesh instead.
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, base);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    if ui.is_rect_visible(rect) {
        let swept = shimmer_galley(&galley, shimmer_progress(clock), base, theme::text_strong());
        ui.painter()
            .galley(rect.min, std::sync::Arc::new(swept), base);
        if !clock.still {
            ui.ctx().request_repaint_after(ANIMATION_FRAME);
        }
    }
    response
}

/// `galley` colored with the shimmer gradient. Glyph quads are cut where the
/// gradient bends, so the GPU's linear blend across each piece reproduces the
/// gradient exactly instead of flattening its peak inside a glyph.
fn shimmer_galley(
    galley: &egui::Galley,
    progress: f32,
    base: Color32,
    highlight: Color32,
) -> egui::Galley {
    let mut swept = galley.clone();
    let width = galley.size().x;
    if width <= 0.0 {
        return swept;
    }
    let color_at = |x: f32| shimmer_color(shimmer_stop(x, width, progress), base, highlight);
    let bends = SHIMMER_STOPS.map(|stop| (stop - 0.75 + progress).rem_euclid(1.0) * 2.0 * width);
    for placed in &mut swept.rows {
        let origin = placed.pos.x - galley.rect.left();
        let row = std::sync::Arc::make_mut(&mut placed.row);
        sweep_row(row, origin, &bends, &color_at);
    }
    swept.num_vertices = swept
        .rows
        .iter()
        .map(|row| row.visuals.mesh.vertices.len())
        .sum();
    swept.num_indices = swept
        .rows
        .iter()
        .map(|row| row.visuals.mesh.indices.len())
        .sum();
    swept
}

/// Recolors one row's glyphs. `origin` is the row's x within the label and
/// `bends` are label x positions where glyph quads are cut.
fn sweep_row(
    row: &mut egui::epaint::text::Row,
    origin: f32,
    bends: &[f32; 3],
    color_at: &impl Fn(f32) -> Color32,
) {
    use egui::epaint::Vertex;

    let mesh = &row.visuals.mesh;
    let quads = mesh.vertices.len() / 4;
    // A plain label tessellates to one quad per inked glyph and nothing else;
    // anything richer only gets its glyph vertices recolored.
    let plain = row.visuals.glyph_vertex_range == (0..mesh.vertices.len())
        && row.visuals.glyph_index_start == 0
        && mesh.vertices.len() == quads * 4
        && mesh.indices.len() == quads * 6;
    if !plain {
        let glyphs = row.visuals.glyph_vertex_range.clone();
        for vertex in &mut row.visuals.mesh.vertices[glyphs] {
            vertex.color = color_at(origin + vertex.pos.x);
        }
        return;
    }
    let mut keep = vec![false; quads];
    for glyph in &row.glyphs {
        if glyph.is_color
            && !glyph.uv_rect.is_nothing()
            && let Some(quad) = keep.get_mut(glyph.first_vertex as usize / 4)
        {
            *quad = true;
        }
    }
    let mut vertices = Vec::with_capacity(mesh.vertices.len() + 4 * bends.len());
    let mut indices = Vec::with_capacity(mesh.indices.len() + 6 * bends.len());
    let mut first = Vec::with_capacity(quads + 1);
    for (quad, corners) in mesh.vertices.as_chunks::<4>().0.iter().enumerate() {
        first.push(vertices.len() as u32);
        let [top_left, top_right, bottom_left, _] = *corners;
        let (left, right) = (top_left.pos.x, top_right.pos.x);
        if keep[quad] || right <= left {
            let start = vertices.len() as u32;
            vertices.extend_from_slice(corners);
            indices.extend([0, 1, 2, 2, 1, 3].map(|index| start + index));
            continue;
        }
        let mut cuts = [left; 5];
        let mut count = 1;
        for bend in bends.iter().map(|bend| bend - origin) {
            if bend > left && bend < right {
                cuts[count] = bend;
                count += 1;
            }
        }
        cuts[count] = right;
        cuts[..=count].sort_by(f32::total_cmp);
        let edge = |x: f32| {
            let u = top_left.uv.x + (top_right.uv.x - top_left.uv.x) * (x - left) / (right - left);
            let color = color_at(origin + x);
            [
                Vertex {
                    pos: pos2(x, top_left.pos.y),
                    uv: pos2(u, top_left.uv.y),
                    color,
                },
                Vertex {
                    pos: pos2(x, bottom_left.pos.y),
                    uv: pos2(u, bottom_left.uv.y),
                    color,
                },
            ]
        };
        for piece in cuts[..=count].windows(2) {
            let ([top_a, bottom_a], [top_b, bottom_b]) = (edge(piece[0]), edge(piece[1]));
            let start = vertices.len() as u32;
            vertices.extend_from_slice(&[top_a, top_b, bottom_a, bottom_b]);
            indices.extend([0, 1, 2, 2, 1, 3].map(|index| start + index));
        }
    }
    first.push(vertices.len() as u32);
    for glyph in &mut row.glyphs {
        glyph.first_vertex = first[(glyph.first_vertex as usize / 4).min(quads)];
    }
    row.visuals.glyph_vertex_range = 0..vertices.len();
    row.visuals.mesh.vertices = vertices;
    row.visuals.mesh.indices = indices;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

pub(crate) const BUTTON_HEIGHT: f32 = 32.0;

pub(crate) fn button_width(ui: &Ui, leading: Option<Icon>, label: &str) -> f32 {
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), theme::medium(13.0), theme::text_strong());
    let icon_width = if leading.is_some() {
        ICON_INLINE + 6.0
    } else {
        0.0
    };
    let padding = if leading.is_some() { 10.0 } else { 12.0 };
    (galley.size().x + icon_width + padding + 12.0).ceil()
}

/// Text button with an optional leading icon. Sizes itself to content.
pub fn button(ui: &mut Ui, kind: ButtonKind, leading: Option<Icon>, label: &str) -> Response {
    let (fg, bg, hover_bg, border) = match kind {
        ButtonKind::Primary => (
            theme::on_primary(),
            theme::primary(),
            theme::primary_hover(),
            None,
        ),
        ButtonKind::Secondary => (
            theme::text_strong(),
            theme::raised(),
            theme::surface_hover(),
            Some(theme::border_strong()),
        ),
        ButtonKind::Ghost => (
            theme::text_muted(),
            Color32::TRANSPARENT,
            theme::surface_hover(),
            None,
        ),
        ButtonKind::Danger => (
            theme::danger(),
            Color32::TRANSPARENT,
            theme::danger_wash(),
            Some(theme::danger().gamma_multiply(0.32)),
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
    // Whole points keep the outline crisp wherever the button is aligned.
    let size = vec2(button_width(ui, leading, label), BUTTON_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = ease(ui, response.id.with("hover"), response.hovered());
    let fg = if kind == ButtonKind::Ghost {
        fg.lerp_to_gamma(theme::text_strong(), hover)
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
    icon_button_with(ui, icon, size, false, tooltip, Some(tooltip))
}

/// Icon button with its own accessible label, lit while `on` so it can act
/// as a view toggle. Pass no tooltip when the caller adds a richer one.
pub(crate) fn icon_button_with(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    on: bool,
    label: &str,
    tooltip: Option<&str>,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = ease(ui, response.id.with("hover"), response.hovered() || on);
    let radius = CornerRadius::same(if size < 28.0 {
        theme::RADIUS_SM
    } else {
        theme::RADIUS
    });
    ui.painter().rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    focus_ring(ui, &response, radius);
    let glyph = glyph_size(size);
    paint_icon(
        ui,
        Rect::from_center_size(rect.center(), Vec2::splat(glyph)),
        icon,
        theme::text_muted().lerp_to_gamma(theme::text_strong(), hover),
    );
    hand_on_hover(ui, &response);
    match tooltip {
        Some(tooltip) => response.on_hover_text(tooltip),
        None => response,
    }
}

/// An icon button at a fixed center position, for chrome that paints its
/// own layout instead of flowing with egui's.
pub(crate) fn icon_button_at(
    ui: &mut Ui,
    center: Pos2,
    icon: Icon,
    size: f32,
    label: &str,
) -> Response {
    let rect = Rect::from_center_size(center, Vec2::splat(size));
    let response = ui.interact(
        rect,
        ui.scope_id()
            .with((label, center.x as i32, center.y as i32)),
        Sense::click(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = ease(ui, response.id.with("hover"), response.hovered());
    let radius = CornerRadius::same(if size < 28.0 {
        theme::RADIUS_SM
    } else {
        theme::RADIUS
    });
    ui.painter().rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    focus_ring(ui, &response, radius);
    paint_icon(
        ui,
        Rect::from_center_size(center, Vec2::splat(glyph_size(size))),
        icon,
        theme::text_muted().lerp_to_gamma(theme::text_strong(), hover),
    );
    hand_on_hover(ui, &response);
    response.on_hover_text(label)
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
            .layout_no_wrap(caption.to_owned(), theme::medium(12.0), theme::text_muted());
    // The width fits the longer caption so the button never shifts.
    let width = ui
        .painter()
        .layout_no_wrap(
            "Copied".to_owned(),
            theme::medium(12.0),
            theme::text_muted(),
        )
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
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    focus_ring(ui, &response, radius);
    let color = if copied {
        theme::success()
    } else {
        theme::text_muted().lerp_to_gamma(theme::text_strong(), hover)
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
            .color(theme::text_faint()),
    );
}

/// `path` with the home directory written as `~`.
pub(crate) fn shorten_home(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && path.starts_with(&home) => {
            format!("~{}", &path[home.len()..])
        }
        _ => path.to_owned(),
    }
}

/// A workspace path in monospace chrome. It is shown whole when it fits;
/// otherwise its middle collapses so the leaf folders, which tell workspaces
/// apart, stay visible. The full path stays the accessible label and tooltip.
pub(crate) fn path_label(ui: &mut Ui, path: &str, font: egui::FontId, color: Color32) -> Response {
    let full = shorten_home(path);
    let glyph = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0'));
    let fits = (ui.available_width() / glyph).floor().max(0.0) as usize;
    let shown = compact_path(path, fits);
    let response = truncated(ui, RichText::new(shown).font(font).color(color));
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &full));
    response.on_hover_text(path)
}

/// `path` in at most `max_chars`, keeping its last two components. A path
/// with nothing to collapse comes back unchanged for the label to truncate.
pub(crate) fn compact_path(path: &str, max_chars: usize) -> String {
    let path = shorten_home(path);
    if path.chars().count() <= max_chars {
        return path;
    }
    let (prefix, rest) = if let Some(rest) = path.strip_prefix("~/") {
        ("~/…/", rest)
    } else if let Some(rest) = path.strip_prefix('/') {
        ("/…/", rest)
    } else {
        ("…/", path.as_str())
    };
    let parts = rest
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    let [.., parent, leaf] = parts[..] else {
        return path;
    };
    if parts.len() == 2 {
        return path;
    }
    let mut suffix = format!("{parent}/{leaf}");
    let available = max_chars.saturating_sub(prefix.chars().count());
    let count = suffix.chars().count();
    if count > available {
        let keep = available.saturating_sub(1).max(1);
        suffix = format!("…{}", suffix.chars().skip(count - keep).collect::<String>());
    }
    format!("{prefix}{suffix}")
}

/// Single-line label that truncates with an ellipsis instead of wrapping.
pub fn truncated(ui: &mut Ui, text: impl Into<WidgetText>) -> Response {
    ui.add(egui::Label::new(text).truncate())
}

pub fn centered_text(ui: &Ui, rect: Rect, text: &str, font: egui::FontId, color: Color32) {
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, text, font, color);
}

/// Meridian mark: a disc split along a meridian, its accent half raised ahead.
/// Proportions match `design/brand/generate.py`.
pub fn logomark(ui: &mut Ui, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_logomark(ui, rect);
    response
}

pub(crate) fn paint_logomark(ui: &Ui, rect: Rect) {
    let [primary, accent] = logomark_halves(rect, ui.pixels_per_point());
    let painter = ui.painter();
    painter.add(primary.shape(theme::text_strong()));
    painter.add(accent.shape(theme::accent()));
}

#[derive(Clone, Copy, Debug)]
struct HalfDisc {
    /// Middle of the flat edge.
    center: Pos2,
    radius: f32,
    /// -1 bulges left, 1 bulges right.
    side: f32,
}

impl HalfDisc {
    fn shape(self, color: Color32) -> Shape {
        const SEGMENTS: usize = 32;
        let points = (0..=SEGMENTS)
            .map(|i| {
                let angle = std::f32::consts::PI * (i as f32 / SEGMENTS as f32 - 0.5);
                self.center + vec2(self.side * angle.cos(), angle.sin()) * self.radius
            })
            .collect();
        Shape::convex_polygon(points, color, Stroke::NONE)
    }
}

/// The two halves of the mark in `rect`. Marks 32 points and smaller use the
/// wider small seam, and the flat edges land on physical pixels.
fn logomark_halves(rect: Rect, pixels_per_point: f32) -> [HalfDisc; 2] {
    let (step, gap) = if rect.height() <= 32.0 {
        (0.26, 0.17)
    } else {
        (0.22, 0.095)
    };
    let radius = rect.height() / (2.0 + step);
    let center = rect.center();
    let half_gap = (radius * gap / 2.0).max(0.5 / pixels_per_point);
    let edge = |x: f32| x.round_to_pixels(pixels_per_point);
    [
        HalfDisc {
            center: pos2(edge(center.x - half_gap), center.y + radius * step / 2.0),
            radius,
            side: -1.0,
        },
        HalfDisc {
            center: pos2(edge(center.x + half_gap), center.y - radius * step / 2.0),
            radius,
            side: 1.0,
        },
    ]
}

/// A row of mutually exclusive options. The highlight slides to the chosen
/// one instead of jumping. Returns the index the user picked, if any.
pub fn segmented(ui: &mut Ui, id: egui::Id, options: &[&str], selected: usize) -> Option<usize> {
    segmented_sized(ui, id, options, selected, 32.0)
}

/// A segmented control `height` tall, for bars shorter than a row.
pub(crate) fn segmented_sized(
    ui: &mut Ui,
    id: egui::Id,
    options: &[&str],
    selected: usize,
    height: f32,
) -> Option<usize> {
    const INSET: f32 = 3.0;
    let galleys = options
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), theme::medium(12.5), theme::text())
        })
        .collect::<Vec<_>>();
    let segment = galleys
        .iter()
        .map(|galley| galley.size().x + 28.0)
        .fold(0.0, f32::max);
    let (rect, _) = ui.allocate_exact_size(
        vec2(segment * options.len() as f32 + INSET * 2.0, height),
        Sense::hover(),
    );
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS),
        theme::code(),
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
    let slot = |index: usize| {
        Rect::from_min_size(
            pos2(
                rect.left() + INSET + segment * index as f32,
                rect.top() + INSET,
            ),
            vec2(segment, height - INSET * 2.0),
        )
    };
    let x = ui
        .ctx()
        .animate_value_with_time(id.with("indicator"), slot(selected).left(), 0.22);
    let indicator = Rect::from_min_size(pos2(x, slot(selected).top()), slot(selected).size());
    ui.painter().rect(
        indicator,
        CornerRadius::same(theme::RADIUS - INSET as u8 + 1),
        theme::surface_hover(),
        Stroke::new(1.0, theme::border_strong()),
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
        let color = theme::text_muted()
            .lerp_to_gamma(theme::text(), hover)
            .lerp_to_gamma(theme::text_strong(), active);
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
        .fill(theme::raised())
        .stroke(Stroke::new(1.0_f32, theme::border_strong()))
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
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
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
            theme::text_muted().lerp_to_gamma(color, hover),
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
    fn logomark_keeps_a_visible_seam_inside_its_rect() {
        for size in [16.0, 18.0, 24.0, 32.0, 40.0, 64.0] {
            for pixels_per_point in [1.0, 1.5, 2.0] {
                let rect = Rect::from_min_size(pos2(10.3, 20.7), Vec2::splat(size));
                let [left, right] = logomark_halves(rect, pixels_per_point);
                let seam = (right.center.x - left.center.x) * pixels_per_point;
                assert!(
                    seam > 0.999,
                    "{size}pt at {pixels_per_point}x: seam {seam}px"
                );
                assert!(
                    right.center.y < left.center.y,
                    "the accent half sits higher"
                );
                for half in [left, right] {
                    let bounds = Rect::from_min_max(
                        pos2(
                            half.center.x.min(half.center.x + half.side * half.radius),
                            half.center.y - half.radius,
                        ),
                        pos2(
                            half.center.x.max(half.center.x + half.side * half.radius),
                            half.center.y + half.radius,
                        ),
                    );
                    assert!(
                        rect.expand(0.5 / pixels_per_point).contains_rect(bounds),
                        "{size}pt at {pixels_per_point}x: {bounds:?} leaves {rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn code_without_a_known_language_keeps_the_callers_color_and_font() {
        let ctx = egui::Context::default();
        let font = theme::mono(12.0);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for (path, text) in [
                ("notes.txt", "fn main() {}"),
                ("Makefile", "all: build"),
                ("a.rs", "   "),
            ] {
                let job = code_job(
                    ui,
                    text,
                    code_language(path),
                    font.clone(),
                    theme::diff_add(),
                );
                assert_eq!(job.text, text);
                assert!(
                    job.sections
                        .iter()
                        .all(|section| section.format.color == theme::diff_add()
                            && section.format.font_id == font),
                    "{path} must not be highlighted"
                );
            }
            let job = code_job(
                ui,
                "fn main() {}",
                code_language("src/main.rs"),
                font.clone(),
                theme::diff_add(),
            );
            assert!(
                job.sections
                    .iter()
                    .all(|section| section.format.font_id == font)
            );
            assert!(
                job.sections
                    .iter()
                    .any(|section| section.format.color == theme::syntax_keyword())
            );
        });
        output.textures_delta.clear();
    }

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
    fn keycaps_draw_the_command_key_as_a_glyph_beside_its_letter() {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut cap = Rect::NOTHING;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::theme::install(ui.ctx());
            cap = keycap(ui, "⌘N").rect;
        });
        output.textures_delta.clear();
        let glyph = output
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Rect(rect) if rect.brush.is_some() => Some(rect.rect),
                _ => None,
            })
            .expect("the command key is painted as an icon");
        let letter = output
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Text(text) => Some(text),
                _ => None,
            })
            .expect("the letter is painted as text");
        assert_eq!(
            letter.galley.job.text, "N",
            "⌘ must not fall back to a font"
        );
        assert_eq!(glyph.size(), Vec2::splat(COMMAND_GLYPH));
        assert!(cap.contains_rect(glyph) && cap.contains(letter.pos));
        assert!(letter.pos.x >= glyph.right() + COMMAND_GAP - 0.01);
        let content = letter.pos.x + letter.galley.size().x - glyph.left();
        assert!((cap.center().x - (glyph.left() + content / 2.0)).abs() <= 0.5);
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
            Icon::LockKeyhole,
            Icon::Question,
            Icon::Image,
            Icon::Download,
            Icon::Branch,
            Icon::Code,
            Icon::Brain,
            Icon::Lightning,
            Icon::Steer,
            Icon::Archive,
            Icon::Queue,
            Icon::Undo,
            Icon::Command,
            Icon::Trash,
            Icon::Gear,
            Icon::Palette,
            Icon::Sun,
            Icon::Moon,
            Icon::Monitor,
            Icon::Robot,
            Icon::PullRequest,
            Icon::Refresh,
        ];
        for scale in [1.0, 2.0] {
            let ctx = egui::Context::default();
            egui_extras::install_image_loaders(&ctx);
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 200.0))),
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

    fn styled_harness<State>(
        size: Vec2,
        state: State,
        mut app: impl FnMut(&mut Ui, &mut State) + 'static,
    ) -> egui_kittest::Harness<'static, State> {
        let mut styled = false;
        egui_kittest::Harness::builder()
            .with_size(size)
            .build_ui_state(
                move |ui, state| {
                    if !styled {
                        theme::install(ui.ctx());
                        egui_extras::install_image_loaders(ui.ctx());
                        styled = true;
                        ui.ctx().request_discard("installing fonts");
                        return;
                    }
                    app(ui, state);
                },
                state,
            )
    }

    #[test]
    fn cover_crop_fills_the_tile_from_the_image_center() {
        let close = |uv: Rect, min: [f32; 2], max: [f32; 2]| {
            let expected = Rect::from_min_max(min.into(), max.into());
            assert!(
                (uv.min - expected.min).length() < 1e-5 && (uv.max - expected.max).length() < 1e-5,
                "{uv:?} != {expected:?}"
            );
        };
        let square = Vec2::splat(54.0);
        close(
            cover_uv(vec2(200.0, 100.0), square),
            [0.25, 0.0],
            [0.75, 1.0],
        );
        close(
            cover_uv(vec2(30.0, 120.0), square),
            [0.0, 0.375],
            [1.0, 0.625],
        );
        close(
            cover_uv(vec2(300.0, 100.0), vec2(60.0, 40.0)),
            [0.25, 0.0],
            [0.75, 1.0],
        );
        close(cover_uv(vec2(64.0, 64.0), square), [0.0, 0.0], [1.0, 1.0]);
        close(cover_uv(Vec2::ZERO, square), [0.0, 0.0], [1.0, 1.0]);
        close(
            cover_uv(vec2(10.0, 10.0), Vec2::ZERO),
            [0.0, 0.0],
            [1.0, 1.0],
        );
    }

    #[test]
    fn wrapped_width_is_the_widest_line_egui_will_lay_out() {
        assert_eq!(wrapped_width([], 400.0), 0.0);
        assert_eq!(wrapped_width([56.0], 400.0), 56.5);
        // 56 + 8 + 180 fits; 150 more does not, and starts the second line.
        assert_eq!(wrapped_width([56.0, 180.0, 150.0], 300.0), 244.5);
        // A line that exactly fills the row is kept whole.
        assert_eq!(wrapped_width([146.0, 146.0], 300.0), 300.0);
        assert_eq!(wrapped_width([240.0], 100.0), 100.0);
    }

    #[test]
    fn attachment_tiles_wrap_whole_and_report_the_width_they_take() {
        const ROW: f32 = 380.0;
        let files = [
            ("diagram.png", "PNG · 4.2 KiB"),
            ("Spec – résumé.pdf", "PDF · 39 bytes"),
            ("notes.txt", "TXT"),
            ("quarterly-revenue-forecast-v3-final.xlsx", "XLSX · 48 KiB"),
            ("Pasted image.png", "PNG"),
        ];
        let mut harness = styled_harness(
            vec2(ROW + 40.0, 320.0),
            (Vec::new(), 0.0),
            move |ui, (tiles, wrapped): &mut (Vec<(Rect, f32)>, f32)| {
                tiles.clear();
                ui.allocate_ui(vec2(ROW, 320.0), |ui| {
                    attachment_row(ui, |ui| {
                        let mut widths = Vec::new();
                        for (name, detail) in files {
                            let art = if name.ends_with(".png") {
                                TileArt::PendingImage
                            } else {
                                TileArt::Icon(Icon::File)
                            };
                            let width = attachment_tile_width(ui, name, detail, &art, ROW);
                            let id = ui.make_persistent_id(name);
                            let tile = attachment_tile(ui, id, name, detail, art);
                            tiles.push((tile.rect, width));
                            widths.push(width);
                        }
                        *wrapped = wrapped_width(widths, ROW);
                    });
                });
            },
        );
        harness.run();
        let (tiles, wrapped) = harness.state();
        let left = tiles[0].0.left();
        let mut lines = Vec::<f32>::new();
        for (index, (rect, width)) in tiles.iter().enumerate() {
            assert_eq!(
                rect.height(),
                ATTACHMENT_TILE,
                "tile {index} keeps the row height"
            );
            assert_eq!(rect.width(), *width, "tile {index} is as wide as reported");
            assert!(
                rect.left() >= left && rect.right() <= left + ROW,
                "{rect:?}"
            );
            if !lines.contains(&rect.top()) {
                lines.push(rect.top());
                assert_eq!(rect.left(), left, "each line starts at the row edge");
            }
            for (other, _) in &tiles[..index] {
                assert!(!rect.intersects(*other), "{rect:?} overlaps {other:?}");
            }
        }
        assert!(lines.len() >= 2, "five tiles wrap in a {ROW}pt row");
        assert_eq!(tiles[0].0.size(), Vec2::splat(ATTACHMENT_TILE));
        assert!(
            tiles[3].1 <= CARD_MAX_WIDTH,
            "long names elide instead of growing"
        );
        let widest = tiles
            .iter()
            .map(|(rect, _)| rect.right() - left)
            .fold(0.0, f32::max);
        assert!(
            (*wrapped - widest - 0.5).abs() < 1e-3,
            "wrapped width {wrapped} should match the laid-out {widest}"
        );
    }

    #[test]
    fn remove_badge_shows_on_hover_and_removes_its_own_file() {
        use egui_kittest::kittest::Queryable;

        let mut harness = styled_harness(
            vec2(420.0, 160.0),
            vec!["first.txt", "second.txt"],
            |ui, files: &mut Vec<&'static str>| {
                ui.add_space(REMOVE_BADGE_OVERHANG);
                let mut remove = None;
                attachment_row(ui, |ui| {
                    for (index, name) in files.iter().enumerate() {
                        let id = ui.make_persistent_id(*name);
                        let tile = attachment_tile(ui, id, name, "TXT", TileArt::Icon(Icon::File));
                        if remove_badge(ui, &tile, &format!("Remove {name}")).clicked() {
                            remove = Some(index);
                        }
                    }
                });
                if let Some(index) = remove {
                    files.remove(index);
                }
            },
        );
        harness.hover_at(pos2(1.0, 150.0));
        harness.run();
        let badges = |harness: &egui_kittest::Harness<'_, Vec<&'static str>>| {
            harness
                .output()
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Circle(circle) if circle.fill.a() > 0 => Some(circle.center),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(badges(&harness).is_empty(), "badges stay hidden at rest");
        harness.get_by_label("Remove first.txt");

        let second = harness.get_by_label("Preview second.txt").rect();
        harness.get_by_label("Preview second.txt").hover();
        harness.run();
        let shown = badges(&harness);
        assert!(!shown.is_empty(), "hovering a tile reveals its badge");
        let corner = pos2(second.right() - 4.0, second.top() + 4.0);
        assert!(shown.iter().all(|center| center.distance(corner) <= 1.0));

        harness.get_by_label("Remove second.txt").click();
        harness.run();
        assert_eq!(harness.state(), &vec!["first.txt"]);
        assert!(harness.query_by_label("Preview second.txt").is_none());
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
    fn pixel_delays_match_the_loading_state_formulas() {
        for index in 0..9_usize {
            let (row, column) = (index / 3, index % 3);
            let chevron = (column + row.abs_diff(1)) * 90;
            assert_eq!(CHEVRON_DELAYS[index], Some(chevron as u16), "cell {index}");
            let orbit = [0, 1, 2, 5, 8, 7, 6, 3]
                .iter()
                .position(|&cell| cell == index);
            assert_eq!(
                ORBIT_DELAYS[index],
                orbit.map(|step| step as u16 * 110),
                "cell {index}"
            );
        }
        assert_eq!(PIXEL_GRID, 15.0);
    }

    #[test]
    fn ease_in_out_solves_the_css_bezier() {
        // Bisection on x(s), independent of the Newton steps under test.
        let reference = |x: f32| {
            let (mut low, mut high) = (0.0_f64, 1.0_f64);
            for _ in 0..60 {
                let s = (low + high) / 2.0;
                let t = 1.0 - s;
                if 3.0 * t * t * s * 0.42 + 3.0 * t * s * s * 0.58 + s * s * s < f64::from(x) {
                    low = s;
                } else {
                    high = s;
                }
            }
            let s = (low + high) / 2.0;
            (3.0 * (1.0 - s) * s * s + s * s * s) as f32
        };
        for step in 0..=1000 {
            let x = step as f32 / 1000.0;
            assert!((ease_in_out(x) - reference(x)).abs() < 1e-5, "at {x}");
        }
    }

    #[test]
    fn pixel_cells_follow_the_pixel_on_keyframes() {
        let close = |actual: f32, expected: f32| {
            assert!((actual - expected).abs() < 1e-4, "{actual} != {expected}");
        };
        let at = |millis: f64| pixel_opacity(Some(90), 650.0, millis, false);
        close(at(0.0), 0.15);
        close(at(90.0), 0.15);
        close(at(90.0 + 0.09 * 650.0), 0.575);
        close(at(90.0 + 0.18 * 650.0), 1.0);
        close(at(90.0 + 0.30 * 650.0), 1.0);
        close(at(90.0 + 0.52 * 650.0), 0.575);
        close(at(90.0 + 0.62 * 650.0), 0.15);
        close(at(90.0 + 0.90 * 650.0), 0.15);
        close(at(90.0 + 1.30 * 650.0), 1.0);
        close(pixel_opacity(Some(90), 650.0, 300.0, true), 0.15);
        close(pixel_opacity(None, 950.0, 300.0, false), 0.07);
    }

    #[test]
    fn shimmer_sweeps_left_to_right_and_rests_where_css_leaves_it() {
        let (base, highlight) = (theme::text_muted(), theme::text_strong());
        let width = 80.0;
        let color = |x: f32, progress: f32| {
            shimmer_color(shimmer_stop(x, width, progress), base, highlight)
        };
        // The band enters off the left edge, crosses the middle, and leaves right.
        assert_eq!(shimmer_stop(-0.5 * width, width, 0.0), 0.5);
        assert!((0..=80).all(|x| color(x as f32, 0.0) == base));
        assert_eq!(color(0.5 * width, 0.5), highlight);
        assert_eq!(color(0.5 * width - 0.15 * 2.0 * width, 0.5), base);
        assert_eq!(
            color(0.5 * width - 0.075 * 2.0 * width, 0.5),
            base.lerp_to_gamma(highlight, 0.5)
        );
        let moving = LiveClock {
            seconds: 2.1,
            still: false,
        };
        assert!((shimmer_progress(moving) - 0.5).abs() < 1e-6);
        // Reduced motion stops at `background-position: 0%`, lit at the right edge.
        let still = LiveClock {
            seconds: 2.1,
            still: true,
        };
        assert_eq!(color(width, shimmer_progress(still)), highlight);
        assert_eq!(color(0.0, shimmer_progress(still)), base);
    }

    #[test]
    fn shimmer_cuts_glyphs_at_gradient_bends_and_colors_every_vertex_exactly() {
        let ctx = egui::Context::default();
        let mut laid_out = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            laid_out = Some(ui.painter().layout_no_wrap(
                "Working".to_owned(),
                egui::FontId::proportional(13.0),
                theme::text_muted(),
            ));
        });
        output.textures_delta.clear();
        let galley = laid_out.expect("label laid out");
        let width = galley.size().x;
        let mut cut_any = false;
        for progress in [0.0, 0.3, 0.5, 0.62, 0.75, 0.9] {
            let swept =
                shimmer_galley(&galley, progress, theme::text_muted(), theme::text_strong());
            for (placed, original) in swept.rows.iter().zip(&galley.rows) {
                let origin = placed.pos.x - galley.rect.left();
                let mesh = &placed.visuals.mesh;
                let before = &original.visuals.mesh;
                assert_eq!(placed.visuals.glyph_vertex_range, 0..mesh.vertices.len());
                assert_eq!(mesh.indices.len(), mesh.vertices.len() / 4 * 6);
                cut_any |= mesh.vertices.len() > before.vertices.len();
                let span = |vertices: &[egui::epaint::Vertex]| -> f32 {
                    vertices
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|quad| quad[1].pos.x - quad[0].pos.x)
                        .sum()
                };
                assert!((span(&mesh.vertices) - span(&before.vertices)).abs() < 1e-3);
                for vertex in &mesh.vertices {
                    let stop = shimmer_stop(origin + vertex.pos.x, width, progress);
                    assert_eq!(
                        vertex.color,
                        shimmer_color(stop, theme::text_muted(), theme::text_strong())
                    );
                }
                for piece in mesh.vertices.as_chunks::<4>().0 {
                    let (left, right) = (piece[0].pos.x, piece[1].pos.x);
                    for stop in SHIMMER_STOPS {
                        let bend = (stop - 0.75 + progress).rem_euclid(1.0) * 2.0 * width - origin;
                        assert!(
                            bend <= left + 1e-3 || bend >= right - 1e-3,
                            "bend {bend} inside piece {left}..{right}"
                        );
                    }
                }
                for (glyph, unswept) in placed.glyphs.iter().zip(&original.glyphs) {
                    if !unswept.uv_rect.is_nothing() {
                        let start = before.vertices[unswept.first_vertex as usize];
                        let moved = mesh.vertices[glyph.first_vertex as usize];
                        assert_eq!((moved.pos, moved.uv), (start.pos, start.uv));
                    }
                }
            }
        }
        assert!(cut_any, "a band crossing the label cuts some glyph");
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration_label(850), "850ms");
        assert_eq!(duration_label(12_340), "12.3s");
        assert_eq!(duration_label(185_000), "3m 05s");
    }
}

#[cfg(test)]
mod compact_path_tests {
    #[test]
    fn compact_paths_keep_leaf_context_without_long_middle_segments() {
        let path = "/Users/me/Desktop/workspace/meridian/.artifacts/worktrees/integrated-pty-terminal-1209/.artifacts/manual-workspace";
        let compact = super::compact_path(path, 42);
        assert!(compact.chars().count() <= 42);
        assert!(compact.ends_with("manual-workspace"));
        assert!(compact.contains('…'));
    }

    #[test]
    fn short_paths_stay_exact() {
        assert_eq!(super::compact_path("/tmp/meridian", 42), "/tmp/meridian");
    }

    #[test]
    fn paths_with_no_middle_are_never_lengthened() {
        assert_eq!(
            super::compact_path("/a-very-long-single-folder", 10),
            "/a-very-long-single-folder"
        );
        assert_eq!(super::compact_path("/parent/leaf", 8), "/parent/leaf");
    }
}
