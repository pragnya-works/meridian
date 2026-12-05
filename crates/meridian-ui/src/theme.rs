//! Visual language: one dark palette, one typeface family, one spacing scale.
//! Views take colors and fonts from here so the look changes in one place.

use egui::epaint::Shadow;
use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke,
    TextStyle, Theme, Visuals,
};
use egui_extras::syntax_highlighting::{CodeTheme, TokenType};
use std::sync::Arc;

// Graphite ramp. Depth comes from surface steps and hairlines, not shadows.
pub const SIDEBAR: Color32 = Color32::from_rgb(0x0e, 0x0f, 0x11);
pub const BG: Color32 = Color32::from_rgb(0x13, 0x14, 0x16);
pub const CODE: Color32 = Color32::from_rgb(0x0f, 0x10, 0x12);
pub const SURFACE: Color32 = Color32::from_rgb(0x18, 0x19, 0x1c);
pub const RAISED: Color32 = Color32::from_rgb(0x1d, 0x1e, 0x21);
pub const SURFACE_HOVER: Color32 = Color32::from_rgb(0x22, 0x23, 0x26);
pub const BORDER: Color32 = Color32::from_rgb(0x24, 0x25, 0x29);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x30, 0x31, 0x36);

pub const TEXT_STRONG: Color32 = Color32::from_rgb(0xed, 0xed, 0xef);
pub const TEXT: Color32 = Color32::from_rgb(0xd4, 0xd5, 0xd9);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x9e, 0x9f, 0xa6);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x78, 0x79, 0x80);

/// Primary actions are off-white with dark ink; the accent stays rare.
pub const PRIMARY: Color32 = TEXT_STRONG;
pub const PRIMARY_HOVER: Color32 = Color32::from_rgb(0xff, 0xff, 0xff);
pub const ON_PRIMARY: Color32 = Color32::from_rgb(0x13, 0x14, 0x16);

// The brand periwinkle from the app icon: focus, selection and live work.
pub const ACCENT: Color32 = Color32::from_rgb(0x8d, 0x93, 0xf5);
pub const ACCENT_STRONG: Color32 = Color32::from_rgb(0xb0, 0xb4, 0xfa);
pub const ACCENT_WASH: Color32 = Color32::from_rgb(0x1e, 0x1f, 0x2e);
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x10, 0x11, 0x1c);

pub const SUCCESS: Color32 = Color32::from_rgb(0x4c, 0xc3, 0x8a);
pub const WARNING: Color32 = Color32::from_rgb(0xe2, 0xaa, 0x53);
pub const DANGER: Color32 = Color32::from_rgb(0xec, 0x6a, 0x6e);
pub const WARNING_WASH: Color32 = Color32::from_rgb(0x1e, 0x1a, 0x13);
pub const DANGER_WASH: Color32 = Color32::from_rgb(0x21, 0x16, 0x18);

pub const DIFF_ADD: Color32 = Color32::from_rgb(0x6f, 0xd3, 0x9a);
pub const DIFF_ADD_BG: Color32 = Color32::from_rgb(0x12, 0x21, 0x19);
pub const DIFF_DEL: Color32 = Color32::from_rgb(0xf0, 0x8f, 0x92);
pub const DIFF_DEL_BG: Color32 = Color32::from_rgb(0x25, 0x15, 0x17);

// Syntax colors stay pastel so add and remove tints still read behind them.
pub const SYNTAX_KEYWORD: Color32 = Color32::from_rgb(0xd2, 0xa6, 0xec);
pub const SYNTAX_FUNCTION: Color32 = Color32::from_rgb(0x8c, 0xc4, 0xf2);
pub const SYNTAX_STRING: Color32 = Color32::from_rgb(0xe6, 0xc2, 0x8f);
pub const SYNTAX_COMMENT: Color32 = TEXT_FAINT;
pub const SYNTAX_PUNCTUATION: Color32 = TEXT_MUTED;

pub const RADIUS_SM: u8 = 6;
pub const RADIUS: u8 = 8;
pub const RADIUS_LG: u8 = 12;
pub const RADIUS_XL: u8 = 16;

/// Hover, press and toggle transitions.
pub const QUICK: f32 = 0.12;

/// Width of the reading column in the timeline and composer.
pub const COLUMN_WIDTH: f32 = 760.0;

const REGULAR: &[u8] = include_bytes!("../assets/fonts/Geist-Regular.ttf");
const MEDIUM: &[u8] = include_bytes!("../assets/fonts/Geist-Medium.ttf");
const SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Geist-SemiBold.ttf");
const MONO: &[u8] = include_bytes!("../assets/fonts/GeistMono-Regular.ttf");
const BENGALI: &[u8] = include_bytes!("../assets/fonts/NotoSansBengali.ttf");

pub fn body(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

pub fn code_theme(font: FontId) -> CodeTheme {
    let mut theme = CodeTheme::dark(font.size);
    for (token, color) in [
        (TokenType::Comment, SYNTAX_COMMENT),
        (TokenType::Function, SYNTAX_FUNCTION),
        (TokenType::Keyword, SYNTAX_KEYWORD),
        (TokenType::Literal, TEXT),
        (TokenType::StringLiteral, SYNTAX_STRING),
        (TokenType::Punctuation, SYNTAX_PUNCTUATION),
    ] {
        let format = theme.format_mut(token);
        format.font_id = font.clone();
        format.color = color;
    }
    theme
}

pub fn install(context: &Context) {
    context.set_fonts(fonts());
    context.set_theme(Theme::Dark);
    context.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, body(12.0)),
            (TextStyle::Body, body(14.0)),
            (TextStyle::Button, medium(13.0)),
            (TextStyle::Heading, semibold(17.0)),
            (TextStyle::Monospace, mono(12.5)),
        ]
        .into();
        let spacing = &mut style.spacing;
        spacing.item_spacing = egui::vec2(8.0, 6.0);
        spacing.button_padding = egui::vec2(10.0, 5.0);
        spacing.interact_size.y = 28.0;
        spacing.menu_margin = egui::Margin::same(4);
        spacing.window_margin = egui::Margin::same(10);
        spacing.combo_width = 120.0;
        spacing.scroll = egui::style::ScrollStyle::floating();
        spacing.scroll.floating_width = 6.0;
        spacing.scroll.bar_width = 8.0;
        spacing.scroll.bar_inner_margin = 2.0;
        // Handles take the text color, so keep them translucent.
        spacing.scroll.active_handle_opacity = 0.28;
        spacing.scroll.interact_handle_opacity = 0.5;
        style.visuals = visuals();
        style.interaction.selectable_labels = false;
        style.url_in_tooltip = false;
    });
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in [
        ("geist", REGULAR),
        ("geist-medium", MEDIUM),
        ("geist-semibold", SEMIBOLD),
        ("geist-mono", MONO),
        ("noto-bengali", BENGALI),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    // egui's bundled fonts stay as fallbacks for emoji and symbols.
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_fallback = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    let family = |primary: &str, rest: &[String]| {
        std::iter::once(primary.to_owned())
            .chain(rest.iter().cloned())
            .collect::<Vec<_>>()
    };
    fonts
        .families
        .insert(FontFamily::Proportional, family("geist", &fallback));
    fonts.families.insert(
        FontFamily::Name("medium".into()),
        family("geist-medium", &fallback),
    );
    fonts.families.insert(
        FontFamily::Name("semibold".into()),
        family("geist-semibold", &fallback),
    );
    fonts
        .families
        .insert(FontFamily::Monospace, family("geist-mono", &mono_fallback));
    for family in fonts.families.values_mut() {
        family.push("noto-bengali".to_owned());
    }
    fonts
}

fn visuals() -> Visuals {
    let mut visuals = Visuals::dark();
    visuals.override_text_color = None;
    visuals.panel_fill = BG;
    visuals.window_fill = RAISED;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(RADIUS_XL);
    visuals.menu_corner_radius = CornerRadius::same(RADIUS_LG);
    visuals.window_shadow = Shadow {
        offset: [0, 16],
        blur: 48,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };
    visuals.popup_shadow = popup_shadow();
    visuals.extreme_bg_color = SURFACE;
    visuals.faint_bg_color = SURFACE;
    visuals.code_bg_color = CODE;
    visuals.hyperlink_color = ACCENT_STRONG;
    visuals.warn_fg_color = WARNING;
    visuals.error_fg_color = DANGER;
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0x8d, 0x93, 0xf5, 0x50);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_STRONG);
    visuals.text_cursor.stroke = Stroke::new(1.5_f32, ACCENT_STRONG);
    visuals.striped = false;
    visuals.indent_has_left_vline = false;
    visuals.collapsing_header_frame = false;
    visuals.button_frame = true;

    let radius = CornerRadius::same(RADIUS);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = BG;
    widgets.noninteractive.weak_bg_fill = SURFACE;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    widgets.noninteractive.corner_radius = radius;

    widgets.inactive.bg_fill = SURFACE;
    widgets.inactive.weak_bg_fill = SURFACE;
    widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    widgets.inactive.corner_radius = radius;
    widgets.inactive.expansion = 0.0;

    widgets.hovered.bg_fill = SURFACE_HOVER;
    widgets.hovered.weak_bg_fill = SURFACE_HOVER;
    widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_STRONG);
    widgets.hovered.corner_radius = radius;
    widgets.hovered.expansion = 0.0;

    widgets.active.bg_fill = RAISED;
    widgets.active.weak_bg_fill = RAISED;
    widgets.active.bg_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    widgets.active.fg_stroke = Stroke::new(1.0_f32, TEXT_STRONG);
    widgets.active.corner_radius = radius;
    widgets.active.expansion = 0.0;

    widgets.open.bg_fill = RAISED;
    widgets.open.weak_bg_fill = RAISED;
    widgets.open.bg_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT_STRONG);
    widgets.open.corner_radius = radius;
    visuals
}

/// Soft neutral shadow for menus and popovers floating over content.
pub fn popup_shadow() -> Shadow {
    Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(96),
    }
}
