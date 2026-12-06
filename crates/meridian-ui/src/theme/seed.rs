//! A theme variant is a handful of seed colors. [`derive`] grows them into a
//! full [`Palette`] whose text, accents and syntax always stay readable, so
//! any pair a user picks still produces a usable interface.

use super::Palette;
use egui::Color32;
use egui::ecolor::linear_f32_from_gamma_u8;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Seed {
    #[serde(with = "hex")]
    pub background: Color32,
    #[serde(with = "hex")]
    pub foreground: Color32,
    #[serde(with = "hex")]
    pub accent: Color32,
    #[serde(with = "hex")]
    pub success: Color32,
    #[serde(with = "hex")]
    pub warning: Color32,
    #[serde(with = "hex")]
    pub danger: Color32,
    #[serde(with = "hex")]
    pub keyword: Color32,
    #[serde(with = "hex")]
    pub function: Color32,
    #[serde(with = "hex")]
    pub string: Color32,
}

/// Where each surface sits between the background (0) and the text (1).
/// Negative steps fall away from the text: dark themes sink the sidebar and
/// code wells below the page, light themes lift raised cards to white.
struct Ramp {
    sidebar: f32,
    code: f32,
    surface: f32,
    raised: f32,
    surface_hover: f32,
    border: f32,
    border_strong: f32,
    accent_wash: f32,
    status_wash: f32,
    shade: u8,
}

const DARK: Ramp = Ramp {
    sidebar: -0.023,
    code: -0.018,
    surface: 0.023,
    raised: 0.046,
    surface_hover: 0.069,
    border: 0.078,
    border_strong: 0.133,
    accent_wash: 0.09,
    status_wash: 0.075,
    shade: 255,
};

const LIGHT: Ramp = Ramp {
    sidebar: 0.035,
    code: 0.024,
    surface: 0.03,
    raised: -0.6,
    surface_hover: 0.062,
    border: 0.085,
    border_strong: 0.15,
    accent_wash: 0.1,
    status_wash: 0.09,
    shade: 92,
};

/// Minimum contrast ratios against the surface each role sits on.
const TEXT_STRONG: f32 = 7.0;
const TEXT: f32 = 5.5;
const TEXT_MUTED: f32 = 4.5;
const TEXT_FAINT: f32 = 3.0;
const GRAPHIC: f32 = 3.0;
const READABLE: f32 = 4.5;
/// Headroom between the page and the most extreme text color.
const ROOM: f32 = 8.0;

/// The full palette for `seed`. Settings previews and the live editor ask
/// for many palettes every frame, so recent results are kept.
pub fn derive(seed: &Seed) -> Palette {
    thread_local! {
        static RECENT: RefCell<HashMap<Seed, Palette>> = RefCell::default();
    }
    RECENT.with_borrow_mut(|recent| {
        if let Some(palette) = recent.get(seed) {
            return *palette;
        }
        // ponytail: dropping everything at the cap is enough for previews
        // and color drags; an LRU only pays off with far more themes.
        if recent.len() >= 64 {
            recent.clear();
        }
        let palette = grow(seed);
        recent.insert(*seed, palette);
        palette
    })
}

fn grow(seed: &Seed) -> Palette {
    let dark = is_dark(seed.background);
    let ramp = if dark { &DARK } else { &LIGHT };
    let (extreme, opposite) = if dark {
        (Color32::WHITE, Color32::BLACK)
    } else {
        (Color32::BLACK, Color32::WHITE)
    };
    // A mid-tone page has no text color that reads well, so it moves away
    // from the text until one does.
    let bg = readable(seed.background, extreme, ROOM, opposite);
    let fg = readable(seed.foreground, bg, TEXT_STRONG, extreme);
    let step = |t: f32| {
        if t < 0.0 && !dark {
            mix(bg, Color32::WHITE, -t)
        } else {
            mix(bg, fg, t)
        }
    };
    let code = step(ramp.code);
    let accent = readable(seed.accent, bg, GRAPHIC, fg);
    let success = readable(seed.success, bg, GRAPHIC, fg);
    let danger = readable(seed.danger, bg, READABLE, fg);
    let diff_add_bg = mix(bg, success, ramp.status_wash + 0.005);
    let diff_del_bg = mix(bg, danger, ramp.status_wash + 0.008);
    Palette {
        sidebar: step(ramp.sidebar),
        bg,
        code,
        surface: step(ramp.surface),
        raised: step(ramp.raised),
        surface_hover: step(ramp.surface_hover),
        border: step(ramp.border),
        border_strong: step(ramp.border_strong),
        text_strong: fg,
        text: readable(mix(bg, fg, 0.895), bg, TEXT, fg),
        text_muted: readable(mix(bg, fg, 0.645), bg, TEXT_MUTED, fg),
        text_faint: readable(mix(bg, fg, 0.47), bg, TEXT_FAINT, fg),
        primary: fg,
        primary_hover: if dark {
            mix(fg, Color32::WHITE, 0.6)
        } else {
            mix(fg, bg, 0.14)
        },
        on_primary: bg,
        accent,
        accent_strong: readable(mix(accent, fg, 0.36), bg, READABLE, fg),
        accent_wash: mix(bg, accent, ramp.accent_wash),
        success,
        warning: readable(seed.warning, bg, GRAPHIC, fg),
        danger,
        danger_wash: mix(bg, danger, ramp.status_wash - 0.01),
        diff_add: readable(mix(success, fg, 0.2), diff_add_bg, READABLE, fg),
        diff_add_bg,
        diff_del: readable(mix(danger, fg, 0.2), diff_del_bg, READABLE, fg),
        diff_del_bg,
        syntax_keyword: readable(seed.keyword, code, READABLE, fg),
        syntax_function: readable(seed.function, code, READABLE, fg),
        syntax_string: readable(seed.string, code, READABLE, fg),
        shade: Color32::from_black_alpha(ramp.shade),
    }
}

/// Whether text on `background` reads better in white than in black.
pub(super) fn is_dark(background: Color32) -> bool {
    contrast(background, Color32::WHITE) > contrast(background, Color32::BLACK)
}

/// WCAG contrast ratio between two opaque colors, from 1 to 21.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn luminance(color: Color32) -> f32 {
    0.2126 * linear_f32_from_gamma_u8(color.r())
        + 0.7152 * linear_f32_from_gamma_u8(color.g())
        + 0.0722 * linear_f32_from_gamma_u8(color.b())
}

/// `from` moved `t` of the way to `to` in sRGB, which tracks perceived
/// lightness closely enough for neutral ramps.
fn mix(from: Color32, to: Color32, t: f32) -> Color32 {
    let channel = |a: u8, b: u8| {
        (f32::from(a) + (f32::from(b) - f32::from(a)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(
        channel(from.r(), to.r()),
        channel(from.g(), to.g()),
        channel(from.b(), to.b()),
    )
}

/// The least shift of `color` toward `toward` that reaches `ratio` against
/// `surface`, or `toward` itself when nothing closer does.
fn readable(color: Color32, surface: Color32, ratio: f32, toward: Color32) -> Color32 {
    (0..=20)
        .map(|step| mix(color, toward, step as f32 / 20.0))
        .find(|candidate| contrast(*candidate, surface) >= ratio)
        .unwrap_or(toward)
}

/// `#rrggbb`, the form the editor shows and theme files store.
pub fn to_hex(color: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b())
}

/// Reads `#rgb` or `#rrggbb`, with or without the `#`.
pub fn parse_hex(text: &str) -> Option<Color32> {
    let digits = text.trim().trim_start_matches('#');
    if !digits.chars().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let value = |range: std::ops::Range<usize>| u8::from_str_radix(&digits[range], 16).ok();
    match digits.len() {
        3 => {
            let short = |index: usize| value(index..index + 1).map(|digit| digit * 17);
            Some(Color32::from_rgb(short(0)?, short(1)?, short(2)?))
        }
        6 => Some(Color32::from_rgb(value(0..2)?, value(2..4)?, value(4..6)?)),
        _ => None,
    }
}

mod hex {
    use super::*;

    pub fn serialize<S: Serializer>(color: &Color32, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&to_hex(*color))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Color32, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse_hex(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("“{text}” is not a #rrggbb color")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::BUILT_IN;

    fn assert_readable(palette: &Palette, name: &str) {
        let checks = [
            ("text_strong", palette.text_strong, palette.bg, TEXT_STRONG),
            ("text", palette.text, palette.bg, TEXT),
            ("text_muted", palette.text_muted, palette.bg, TEXT_MUTED),
            ("text_faint", palette.text_faint, palette.bg, TEXT_FAINT),
            ("accent", palette.accent, palette.bg, GRAPHIC),
            ("accent_strong", palette.accent_strong, palette.bg, READABLE),
            ("danger", palette.danger, palette.bg, READABLE),
            ("diff_add", palette.diff_add, palette.diff_add_bg, READABLE),
            ("diff_del", palette.diff_del, palette.diff_del_bg, READABLE),
            ("keyword", palette.syntax_keyword, palette.code, READABLE),
            ("function", palette.syntax_function, palette.code, READABLE),
            ("string", palette.syntax_string, palette.code, READABLE),
        ];
        for (role, color, surface, ratio) in checks {
            let actual = contrast(color, surface);
            // Hand-tuned palettes sit at the derived floors within rounding.
            assert!(
                actual >= ratio - 0.15,
                "{name}: {role} {} on {} is {actual:.2}:1, wants {ratio}:1",
                to_hex(color),
                to_hex(surface),
            );
        }
    }

    #[test]
    fn every_built_in_variant_stays_readable() {
        for theme in &BUILT_IN {
            for (mode, variant) in [("light", &theme.light), ("dark", &theme.dark)] {
                assert_readable(&variant.palette(), &format!("{} {mode}", theme.name));
            }
        }
    }

    #[test]
    fn hostile_seeds_still_produce_readable_palettes() {
        let gray = Color32::from_gray(128);
        for background in [
            Color32::BLACK,
            Color32::WHITE,
            gray,
            Color32::from_rgb(0, 0, 90),
        ] {
            let seed = Seed {
                background,
                foreground: background,
                accent: background,
                success: background,
                warning: background,
                danger: background,
                keyword: background,
                function: background,
                string: background,
            };
            assert_readable(&derive(&seed), &to_hex(background));
        }
    }

    #[test]
    fn deriving_the_meridian_seed_matches_the_tuned_dark_lightness() {
        let derived = derive(&crate::theme::MERIDIAN.dark.seed);
        let tuned = crate::theme::MERIDIAN_DARK;
        // Meridian's neutrals carry a cool tint; the derived ramp matches
        // their lightness, which is what the steps encode.
        let lightness =
            |color: Color32| (0..3).map(|channel| f32::from(color[channel])).sum::<f32>() / 3.0;
        let close = |a: Color32, b: Color32| (lightness(a) - lightness(b)).abs() <= 2.0;
        for (role, a, b) in [
            ("sidebar", derived.sidebar, tuned.sidebar),
            ("code", derived.code, tuned.code),
            ("surface", derived.surface, tuned.surface),
            ("raised", derived.raised, tuned.raised),
            ("surface_hover", derived.surface_hover, tuned.surface_hover),
            ("border", derived.border, tuned.border),
            ("border_strong", derived.border_strong, tuned.border_strong),
            ("text", derived.text, tuned.text),
            ("text_muted", derived.text_muted, tuned.text_muted),
            ("text_faint", derived.text_faint, tuned.text_faint),
            ("accent_wash", derived.accent_wash, tuned.accent_wash),
        ] {
            assert!(
                close(a, b),
                "{role}: derived {} vs {}",
                to_hex(a),
                to_hex(b)
            );
        }
    }

    #[test]
    fn hex_colors_parse_in_short_and_long_form() {
        assert_eq!(
            parse_hex("#8d93f5"),
            Some(Color32::from_rgb(0x8d, 0x93, 0xf5))
        );
        assert_eq!(parse_hex(" FFF "), Some(Color32::WHITE));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("#ggg"), None);
        assert_eq!(parse_hex("#ééé"), None);
        assert_eq!(to_hex(Color32::from_rgb(1, 2, 255)), "#0102ff");
    }
}
