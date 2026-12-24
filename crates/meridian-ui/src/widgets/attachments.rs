//! Attachment tiles: image thumbnails, file cards and their remove badge.

use super::icons::{ICON_INDICATOR, ICON_LABEL, ICON_TOOLBAR, Icon};
use super::{ease, focus_ring, hand_on_hover, paint_icon, paint_spinner, single_line};
use crate::theme;
use egui::{
    Color32, CornerRadius, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
    pos2, vec2,
};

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

#[cfg(test)]
mod tests;
