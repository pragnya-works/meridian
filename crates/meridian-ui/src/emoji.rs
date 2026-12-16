//! Emoji are drawn by the machine's own emoji font: Apple Color Emoji on
//! macOS, the system's emoji family elsewhere.
//!
//! egui asks the [`rasterizer`] about every grapheme cluster before any font,
//! so chat, inputs, code, diffs and the terminal all get the same glyphs. A
//! whole sequence becomes one bitmap, which holds only if nothing cuts it
//! apart first: see [`cluster`].

#[cfg(target_os = "macos")]
mod coretext;
#[cfg(any(test, not(target_os = "macos")))]
mod font_file;

pub(crate) mod cluster;

use egui::Context;
use egui::epaint::text::{FontPriority, GlyphRasterizer, RasterizedGlyph, has_emoji_presentation};

const KEY: &str = "meridian.system-emoji";

/// The longest sequences Unicode recommends stay under 50 bytes. Anything far
/// past that is not an emoji, whatever it starts with.
const MAX_CLUSTER_BYTES: usize = 128;

/// Text in the app tops out far below this; a bigger bitmap would only crowd
/// the glyph atlas.
const MAX_FONT_SIZE_PX: f32 = 512.0;

/// Draws emoji on `context` from here on. Safe to call again.
pub(crate) fn install(context: &Context) {
    // One font per context, found once however often the theme is installed.
    #[cfg(not(target_os = "macos"))]
    let font = context.data_mut(|data| {
        data.get_temp_mut_or_insert_with(egui::Id::unique(KEY), font_file::EmojiFont::preload)
            .clone()
    });
    context.add_glyph_rasterizer(
        GlyphRasterizer::new(KEY, move |request| {
            rasterize(request.cluster, request.font_size_px, |cluster, size_px| {
                #[cfg(target_os = "macos")]
                return coretext::rasterize(cluster, size_px);
                #[cfg(not(target_os = "macos"))]
                return font_file::rasterize(&font, cluster, size_px);
            })
        })
        .with_priority(FontPriority::Highest),
    );
}

/// Is this grapheme cluster shown as a picture rather than as text?
///
/// Follows Unicode's presentation rules, so `❤️` and `1️⃣` are pictures while
/// `❤`, `©` and `1` stay text.
pub(crate) fn is_emoji(cluster: &str) -> bool {
    let Some(base) = cluster.chars().next() else {
        return false;
    };
    if base.is_ascii() {
        // Only a keycap: a stray selector after a letter changes nothing.
        return cluster.len() <= MAX_CLUSTER_BYTES && cluster.ends_with('\u{20E3}');
    }
    cluster.len() <= MAX_CLUSTER_BYTES
        && !cluster.contains('\u{FE0E}')
        // Pictographs that default to text, such as a bare 🛠, have no text
        // font to fall to.
        && (has_emoji_presentation(cluster) || ('\u{1F000}'..='\u{1FAFF}').contains(&base))
}

/// Hands emoji at a sane size to the platform's `draw`. `None` leaves the
/// cluster to the ordinary fonts.
fn rasterize(
    cluster: &str,
    size_px: f32,
    draw: impl FnOnce(&str, f32) -> Option<RasterizedGlyph>,
) -> Option<RasterizedGlyph> {
    (is_emoji(cluster) && (1.0..=MAX_FONT_SIZE_PX).contains(&size_px))
        .then(|| draw(cluster, size_px))
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presentation_decides_what_is_a_picture() {
        for cluster in ["😀", "❤️", "1️⃣", "#\u{20E3}", "🇮🇳", "👍🏽", "🛠", "❤‍🔥"]
        {
            assert!(is_emoji(cluster), "{cluster:?}");
        }
        for cluster in [
            "",
            "a",
            "1",
            "#",
            "©",
            "❤",
            "✔",
            "❤︎",
            "😀︎",
            "a\u{FE0F}",
            "1\u{FE0F}",
            "é",
            "ক্ষ",
        ] {
            assert!(!is_emoji(cluster), "{cluster:?}");
        }
        assert!(!is_emoji(&format!("😀{}", "\u{301}".repeat(100))));
    }

    #[test]
    fn sizes_out_of_range_are_left_to_the_fonts() {
        for size in [0.0, -1.0, f32::NAN, f32::INFINITY, MAX_FONT_SIZE_PX + 1.0] {
            let drawn = rasterize("😀", size, |_, _| panic!("{size} reached the platform"));
            assert!(drawn.is_none(), "{size}");
        }
    }
}
