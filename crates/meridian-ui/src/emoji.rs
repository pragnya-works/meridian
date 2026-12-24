#[cfg(target_os = "macos")]
mod coretext;
#[cfg(any(test, not(target_os = "macos")))]
mod font_file;

pub(crate) mod cluster;

use egui::Context;
use egui::epaint::text::{FontPriority, GlyphRasterizer, RasterizedGlyph, has_emoji_presentation};

const KEY: &str = "meridian.system-emoji";

const MAX_CLUSTER_BYTES: usize = 128;

const MAX_FONT_SIZE_PX: f32 = 512.0;

pub(crate) fn install(context: &Context) {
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

pub(crate) fn is_emoji(cluster: &str) -> bool {
    let Some(base) = cluster.chars().next() else {
        return false;
    };
    if base.is_ascii() {
        return cluster.len() <= MAX_CLUSTER_BYTES && cluster.ends_with('\u{20E3}');
    }
    cluster.len() <= MAX_CLUSTER_BYTES
        && !cluster.contains('\u{FE0E}')
        && (has_emoji_presentation(cluster) || ('\u{1F000}'..='\u{1FAFF}').contains(&base))
}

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
