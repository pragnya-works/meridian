//! Themes that ship with Meridian. Meridian's own variants are tuned by
//! hand; the rest derive from the seeds their authors publish.

use super::{Palette, Seed, derive};
use egui::Color32;

pub struct BuiltIn {
    pub id: &'static str,
    pub name: &'static str,
    pub light: Variant,
    pub dark: Variant,
}

pub struct Variant {
    pub seed: Seed,
    tuned: Option<Palette>,
}

impl Variant {
    pub fn palette(&self) -> Palette {
        self.tuned.unwrap_or_else(|| derive(&self.seed))
    }
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the theme seed constructor is a compact const table of independent palette channels"
)]
const fn seed(
    background: u32,
    foreground: u32,
    accent: u32,
    success: u32,
    warning: u32,
    danger: u32,
    keyword: u32,
    function: u32,
    string: u32,
) -> Seed {
    Seed {
        background: rgb(background),
        foreground: rgb(foreground),
        accent: rgb(accent),
        success: rgb(success),
        warning: rgb(warning),
        danger: rgb(danger),
        keyword: rgb(keyword),
        function: rgb(function),
        string: rgb(string),
    }
}

const fn derived(seed: Seed) -> Variant {
    Variant { seed, tuned: None }
}

/// Graphite ramp with the periwinkle from the app icon.
pub const MERIDIAN_DARK: Palette = Palette {
    sidebar: rgb(0x0e0f11),
    bg: rgb(0x131416),
    code: rgb(0x0f1012),
    surface: rgb(0x18191c),
    raised: rgb(0x1d1e21),
    surface_hover: rgb(0x222326),
    border: rgb(0x242529),
    border_strong: rgb(0x303136),
    text_strong: rgb(0xededef),
    text: rgb(0xd4d5d9),
    text_muted: rgb(0x9e9fa6),
    text_faint: rgb(0x787980),
    primary: rgb(0xededef),
    primary_hover: rgb(0xffffff),
    on_primary: rgb(0x131416),
    accent: rgb(0x8d93f5),
    accent_strong: rgb(0xb0b4fa),
    accent_wash: rgb(0x1e1f2e),
    success: rgb(0x4cc38a),
    warning: rgb(0xe2aa53),
    danger: rgb(0xec6a6e),
    danger_wash: rgb(0x211618),
    diff_add: rgb(0x6fd39a),
    diff_add_bg: rgb(0x122119),
    diff_del: rgb(0xf08f92),
    diff_del_bg: rgb(0x251517),
    syntax_keyword: rgb(0xd2a6ec),
    syntax_function: rgb(0x8cc4f2),
    syntax_string: rgb(0xe6c28f),
    shade: Color32::from_black_alpha(255),
};

/// The same graphite and periwinkle on paper: cool off-white surfaces, ink
/// text and an accent deep enough to hold focus rings on white.
pub const MERIDIAN_LIGHT: Palette = Palette {
    sidebar: rgb(0xf3f3f5),
    bg: rgb(0xfbfbfc),
    code: rgb(0xf5f5f7),
    surface: rgb(0xf3f3f5),
    raised: rgb(0xffffff),
    surface_hover: rgb(0xebebee),
    border: rgb(0xe4e4e8),
    border_strong: rgb(0xd3d4d9),
    text_strong: rgb(0x18191c),
    text: rgb(0x34353a),
    text_muted: rgb(0x60616a),
    text_faint: rgb(0x8a8b93),
    primary: rgb(0x18191c),
    primary_hover: rgb(0x2e2f33),
    on_primary: rgb(0xfbfbfc),
    accent: rgb(0x6268e6),
    accent_strong: rgb(0x4b51cc),
    accent_wash: rgb(0xedeefc),
    success: rgb(0x1f9a62),
    warning: rgb(0xb7771c),
    danger: rgb(0xd0444a),
    danger_wash: rgb(0xfcecec),
    diff_add: rgb(0x16764a),
    diff_add_bg: rgb(0xe7f5ed),
    diff_del: rgb(0xb8353b),
    diff_del_bg: rgb(0xfbeaeb),
    syntax_keyword: rgb(0x8a3fc4),
    syntax_function: rgb(0x1f6cb8),
    syntax_string: rgb(0x9a5c0a),
    shade: Color32::from_black_alpha(92),
};

pub const MERIDIAN: BuiltIn = BuiltIn {
    id: "meridian",
    name: "Meridian",
    light: Variant {
        seed: seed(
            0xfbfbfc, 0x18191c, 0x6268e6, 0x1f9a62, 0xb7771c, 0xd0444a, 0x8a3fc4, 0x1f6cb8,
            0x9a5c0a,
        ),
        tuned: Some(MERIDIAN_LIGHT),
    },
    dark: Variant {
        seed: seed(
            0x131416, 0xededef, 0x8d93f5, 0x4cc38a, 0xe2aa53, 0xec6a6e, 0xd2a6ec, 0x8cc4f2,
            0xe6c28f,
        ),
        tuned: Some(MERIDIAN_DARK),
    },
};

pub const BUILT_IN: [BuiltIn; 6] = [
    MERIDIAN,
    BuiltIn {
        id: "github",
        name: "GitHub",
        light: derived(seed(
            0xffffff, 0x1f2328, 0x0969da, 0x1a7f37, 0x9a6700, 0xd1242f, 0xcf222e, 0x8250df,
            0x0a3069,
        )),
        dark: derived(seed(
            0x0d1117, 0xe6edf3, 0x4493f8, 0x3fb950, 0xd29922, 0xf85149, 0xff7b72, 0xd2a8ff,
            0xa5d6ff,
        )),
    },
    BuiltIn {
        id: "catppuccin",
        name: "Catppuccin",
        light: derived(seed(
            0xeff1f5, 0x4c4f69, 0x8839ef, 0x40a02b, 0xdf8e1d, 0xd20f39, 0x8839ef, 0x1e66f5,
            0x40a02b,
        )),
        dark: derived(seed(
            0x1e1e2e, 0xcdd6f4, 0xcba6f7, 0xa6e3a1, 0xf9e2af, 0xf38ba8, 0xcba6f7, 0x89b4fa,
            0xa6e3a1,
        )),
    },
    BuiltIn {
        id: "rose-pine",
        name: "Rosé Pine",
        light: derived(seed(
            0xfaf4ed, 0x575279, 0x907aa9, 0x56949f, 0xea9d34, 0xb4637a, 0x286983, 0xd7827e,
            0xea9d34,
        )),
        dark: derived(seed(
            0x191724, 0xe0def4, 0xc4a7e7, 0x9ccfd8, 0xf6c177, 0xeb6f92, 0x31748f, 0xebbcba,
            0xf6c177,
        )),
    },
    BuiltIn {
        id: "solarized",
        name: "Solarized",
        light: derived(seed(
            0xfdf6e3, 0x073642, 0x268bd2, 0x859900, 0xb58900, 0xdc322f, 0x859900, 0x268bd2,
            0x2aa198,
        )),
        dark: derived(seed(
            0x002b36, 0xeee8d5, 0x268bd2, 0x859900, 0xb58900, 0xdc322f, 0x859900, 0x268bd2,
            0x2aa198,
        )),
    },
    BuiltIn {
        id: "gruvbox",
        name: "Gruvbox",
        light: derived(seed(
            0xfbf1c7, 0x3c3836, 0x076678, 0x79740e, 0xb57614, 0x9d0006, 0x9d0006, 0xb57614,
            0x79740e,
        )),
        dark: derived(seed(
            0x282828, 0xebdbb2, 0x83a598, 0xb8bb26, 0xfabd2f, 0xfb4934, 0xfb4934, 0xfabd2f,
            0xb8bb26,
        )),
    },
];
