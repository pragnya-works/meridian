//! Visual language: one palette at a time, one typeface family, one spacing
//! scale. Views read colors through the role functions here, so a theme
//! change repaints everything without touching a view.

mod catalog;
mod seed;

pub use catalog::{BUILT_IN, BuiltIn, MERIDIAN, MERIDIAN_DARK, MERIDIAN_LIGHT};
pub use seed::{Seed, contrast, derive, parse_hex, to_hex};

use egui::epaint::Shadow;
use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke,
    TextStyle, Theme, Visuals,
};
use egui_extras::syntax_highlighting::{CodeTheme, TokenType};
use std::cell::Cell;
use std::sync::Arc;

macro_rules! palette {
    ($($(#[$meta:meta])* $role:ident,)*) => {
        /// Every color a view paints with, by role.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Palette {
            $($(#[$meta])* pub $role: Color32,)*
        }

        $(
            $(#[$meta])*
            pub fn $role() -> Color32 {
                CURRENT.with(|current| current.get().$role)
            }
        )*
    };
}

palette! {
    // Surface ramp. Depth comes from surface steps and hairlines, not shadows.
    sidebar,
    bg,
    code,
    surface,
    raised,
    surface_hover,
    border,
    border_strong,
    text_strong,
    text,
    text_muted,
    text_faint,
    /// Primary actions are ink on the opposite end of the ramp; the accent
    /// stays rare.
    primary,
    primary_hover,
    on_primary,
    /// Focus, selection and live work.
    accent,
    accent_strong,
    accent_wash,
    success,
    warning,
    danger,
    danger_wash,
    diff_add,
    diff_add_bg,
    diff_del,
    diff_del_bg,
    // Syntax colors stay readable on `code` and behind diff tints.
    syntax_keyword,
    syntax_function,
    syntax_string,
    /// Opaque shadow ink; [`shadow`] scales it per elevation.
    shade,
}

impl Palette {
    pub fn is_dark(&self) -> bool {
        seed::is_dark(self.bg)
    }

    pub fn mode(&self) -> Theme {
        if self.is_dark() {
            Theme::Dark
        } else {
            Theme::Light
        }
    }
}

thread_local! {
    // egui paints on one thread, so the active palette lives beside it and
    // every test thread starts from the default.
    static CURRENT: Cell<Palette> = const { Cell::new(MERIDIAN_DARK) };
}

/// The palette views are painting with on this thread.
pub fn palette() -> Palette {
    CURRENT.with(Cell::get)
}

/// Shadow ink at `alpha` on the dark ramp, lighter on light themes.
pub fn shadow(alpha: u8) -> Color32 {
    shade().gamma_multiply(f32::from(alpha) / 255.0)
}

pub const RADIUS_SM: u8 = 6;
pub const RADIUS: u8 = 8;
pub const RADIUS_MD: u8 = 10;
pub const RADIUS_LG: u8 = 12;
pub const RADIUS_XL: u8 = 16;

/// Hover, press and toggle transitions.
pub const QUICK: f32 = 0.12;

/// Whether transitions and looping animations move or change instantly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Motion {
    /// Everything moves. The default, so a UI that is not wired to the system
    /// behaves the same on every machine.
    #[default]
    Full,
    /// Motion is replaced with instant changes.
    Reduced,
    /// Follows the system's reduced-motion setting, read each time it is asked.
    System,
}

impl Motion {
    pub(crate) fn is_reduced(self) -> bool {
        match self {
            Self::Full => false,
            Self::Reduced => true,
            Self::System => system_reduces_motion(),
        }
    }
}

/// The system asks apps to replace motion with instant changes.
#[cfg(target_os = "macos")]
fn system_reduces_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[cfg(not(target_os = "macos"))]
fn system_reduces_motion() -> bool {
    false
}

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
    let palette = palette();
    let mut theme = if palette.is_dark() {
        CodeTheme::dark(font.size)
    } else {
        CodeTheme::light(font.size)
    };
    for (token, color) in [
        (TokenType::Comment, palette.text_faint),
        (TokenType::Function, palette.syntax_function),
        (TokenType::Keyword, palette.syntax_keyword),
        (TokenType::Literal, palette.text),
        (TokenType::StringLiteral, palette.syntax_string),
        (TokenType::Punctuation, palette.text_muted),
    ] {
        let format = theme.format_mut(token);
        format.font_id = font.clone();
        format.color = color;
    }
    theme
}

pub fn install(context: &Context) {
    context.set_fonts(fonts());
    crate::emoji::install(context);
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
        spacing.scroll = hidden_scroll_bars();
        style.interaction.selectable_labels = false;
        style.url_in_tooltip = false;
    });
    apply(context, &palette());
}

/// Scroll areas everywhere, egui's own popups included, keep wheel, drag
/// and keyboard scrolling but never draw or reserve a bar.
fn hidden_scroll_bars() -> egui::style::ScrollStyle {
    egui::style::ScrollStyle {
        floating: true,
        bar_width: 0.0,
        floating_width: 0.0,
        floating_allocated_width: 0.0,
        bar_inner_margin: 0.0,
        bar_outer_margin: 0.0,
        dormant_background_opacity: 0.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 0.0,
        dormant_handle_opacity: 0.0,
        active_handle_opacity: 0.0,
        interact_handle_opacity: 0.0,
        ..Default::default()
    }
}

/// Paints views and egui's own widgets on this thread with `palette`.
pub fn apply(context: &Context, palette: &Palette) {
    CURRENT.with(|current| current.set(*palette));
    let mode = palette.mode();
    context.style_mut_of(mode, |style| style.visuals = visuals(palette));
    context.set_theme(mode);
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
    // egui's bundled fonts stay as fallbacks for symbols, and for emoji on
    // a system without an emoji font (see [`crate::emoji`]).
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

fn visuals(palette: &Palette) -> Visuals {
    let Palette {
        bg,
        code,
        surface,
        raised,
        surface_hover,
        border,
        border_strong,
        text_strong,
        text,
        accent,
        accent_strong,
        warning,
        danger,
        shade,
        ..
    } = *palette;
    let mut visuals = if palette.is_dark() {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.override_text_color = None;
    visuals.panel_fill = bg;
    visuals.window_fill = raised;
    visuals.window_stroke = Stroke::new(1.0_f32, border_strong);
    visuals.window_corner_radius = CornerRadius::same(RADIUS_XL);
    visuals.menu_corner_radius = CornerRadius::same(RADIUS_LG);
    visuals.window_shadow = Shadow {
        offset: [0, 16],
        blur: 48,
        spread: 0,
        color: shade.gamma_multiply(120.0 / 255.0),
    };
    visuals.popup_shadow = Shadow {
        color: shade.gamma_multiply(96.0 / 255.0),
        ..popup_shadow()
    };
    visuals.extreme_bg_color = surface;
    visuals.faint_bg_color = surface;
    visuals.code_bg_color = code;
    visuals.hyperlink_color = accent_strong;
    visuals.warn_fg_color = warning;
    visuals.error_fg_color = danger;
    visuals.selection.bg_fill =
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 0x50);
    visuals.selection.stroke = Stroke::new(1.0_f32, accent_strong);
    visuals.text_cursor.stroke = Stroke::new(1.5_f32, accent_strong);
    visuals.striped = false;
    visuals.indent_has_left_vline = false;
    visuals.collapsing_header_frame = false;
    visuals.button_frame = true;

    let radius = CornerRadius::same(RADIUS);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = bg;
    widgets.noninteractive.weak_bg_fill = surface;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, border);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, text);
    widgets.noninteractive.corner_radius = radius;

    widgets.inactive.bg_fill = surface;
    widgets.inactive.weak_bg_fill = surface;
    widgets.inactive.bg_stroke = Stroke::new(1.0_f32, border);
    widgets.inactive.fg_stroke = Stroke::new(1.0_f32, text);
    widgets.inactive.corner_radius = radius;
    widgets.inactive.expansion = 0.0;

    widgets.hovered.bg_fill = surface_hover;
    widgets.hovered.weak_bg_fill = surface_hover;
    widgets.hovered.bg_stroke = Stroke::new(1.0_f32, border_strong);
    widgets.hovered.fg_stroke = Stroke::new(1.0_f32, text_strong);
    widgets.hovered.corner_radius = radius;
    widgets.hovered.expansion = 0.0;

    widgets.active.bg_fill = raised;
    widgets.active.weak_bg_fill = raised;
    widgets.active.bg_stroke = Stroke::new(1.0_f32, border_strong);
    widgets.active.fg_stroke = Stroke::new(1.0_f32, text_strong);
    widgets.active.corner_radius = radius;
    widgets.active.expansion = 0.0;

    widgets.open.bg_fill = raised;
    widgets.open.weak_bg_fill = raised;
    widgets.open.bg_stroke = Stroke::new(1.0_f32, border_strong);
    widgets.open.fg_stroke = Stroke::new(1.0_f32, text_strong);
    widgets.open.corner_radius = radius;
    visuals
}

/// Soft neutral shadow for menus and popovers floating over content.
pub fn popup_shadow() -> Shadow {
    Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: shadow(96),
    }
}
