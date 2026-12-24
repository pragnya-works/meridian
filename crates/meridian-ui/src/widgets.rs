//! Small widgets shared by the views.

mod attachments;
mod brand;
mod buttons;
mod code;
mod dialogs;
mod icons;
mod keys;
mod labels;
mod loaders;
mod menus;
mod repaint;
mod rows;

use crate::theme;
use egui::{
    Align2, Color32, CornerRadius, Frame, Margin, Rect, RichText, Stroke, TextEdit, Ui, vec2,
};

pub(crate) use attachments::{
    ATTACHMENT_GAP, ATTACHMENT_TILE, CARD_MAX_WIDTH, REMOVE_BADGE_OVERHANG, TileArt,
    attachment_row, attachment_tile, attachment_tile_width, preparing_tile, remove_badge,
    wrapped_width,
};
pub use brand::logomark;
pub(crate) use brand::paint_logomark;
pub(crate) use buttons::{
    BUTTON_HEIGHT, button_width, copy_button, copy_label_button, icon_button_at, icon_button_with,
    recently_copied,
};
pub use buttons::{ButtonKind, button, icon_button};
pub use code::{code_job, code_language};
pub(crate) use dialogs::{dialog, dialog_header};
pub(crate) use icons::{ICON_INDICATOR, ICON_INLINE, ICON_LABEL, ICON_TOOLBAR, icon_image};
pub use icons::{Icon, icon};
pub use keys::{keycap, pill};
pub(crate) use keys::{keycap_size, paint_keycap, shortcut_tooltip};
pub use labels::{caption, centered_text, duration_label, relative_time, truncated};
pub(crate) use labels::{compact_path, path_label};
pub use loaders::{
    LiveClock, PIXEL_GRID, PixelLoader, live_clock, paint_pixel_loader, shimmer_text, spinner,
};
pub(crate) use loaders::{paint_spinner, paint_status_dot};
pub(crate) use menus::segmented_sized;
pub use menus::{menu_frame, menu_item, segmented};
pub(crate) use repaint::{ANIMATION_FRAME, AreaSizes, busy, ease, presize_area, redo_pass};
pub use rows::row;
pub(crate) use rows::{ROW_INSET, single_line};
use rows::{focus_ring, hand_on_hover};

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

pub fn bar_text<'a>(value: &'a mut dyn egui::TextBuffer, hint: &str) -> TextEdit<'a> {
    TextEdit::singleline(value)
        .frame(Frame::NONE)
        .margin(Margin::ZERO)
        .font(theme::body(13.0))
        .hint_text(RichText::new(hint).color(theme::text_muted()))
        .min_size(vec2(0.0, 24.0))
        .align(Align2::LEFT_CENTER)
}

pub fn paint_icon(ui: &Ui, rect: Rect, icon: Icon, color: Color32) {
    icon_image(icon).tint(color).paint_at(ui, rect);
}
