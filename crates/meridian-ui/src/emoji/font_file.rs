//! The system's emoji family, rendered by egui's own text stack in a private
//! set of fonts that holds nothing else: `COLR`, `CBDT` and `sbix` glyphs, as
//! Segoe UI Emoji and Noto Color Emoji ship them.

use egui::epaint::text::{
    FontData, FontDefinitions, FontId, Fonts, GlyphBitmap, LayoutJob, RasterizedGlyph, TextOptions,
};
use egui::{Color32, ColorImage, FontFamily, vec2};
use fontique::{
    Collection, CollectionOptions, GenericFamily, QueryFamily, QueryStatus, SourceCache,
};
use std::sync::{Arc, Mutex, OnceLock};

/// The emoji font of one egui context, found once and shared by every
/// rasterizer call on that context.
#[derive(Clone, Default)]
pub(super) struct EmojiFont(Arc<OnceLock<Option<Mutex<Fonts>>>>);

impl EmojiFont {
    /// Listing the system's fonts can take hundreds of milliseconds, so it
    /// starts on its own thread before the first emoji needs it. If that
    /// thread cannot start, the first emoji loads it instead.
    pub(super) fn preload() -> Self {
        let font = Self::default();
        let loading = font.clone();
        let _ = std::thread::Builder::new()
            .name("meridian-emoji-font".to_owned())
            .spawn(move || loading.fonts().is_some());
        font
    }

    fn fonts(&self) -> Option<&Mutex<Fonts>> {
        self.0.get_or_init(load).as_ref()
    }
}

fn load() -> Option<Mutex<Fonts>> {
    let mut collection = Collection::new(CollectionOptions::default());
    let mut sources = SourceCache::default();
    let mut found = None;
    let mut query = collection.query(&mut sources);
    query.set_families([QueryFamily::Generic(GenericFamily::Emoji)]);
    query.matches_with(|font| {
        if font.charmap().and_then(|map| map.map('😀')).is_some() {
            found = Some(font.clone());
            return QueryStatus::Stop;
        }
        QueryStatus::Continue
    });
    let Some(font) = found else {
        tracing::warn!("no system emoji font; emoji use the text fonts");
        return None;
    };
    let (blob, _) = font.blob.into_raw_parts();
    let mut definitions = FontDefinitions::empty();
    definitions.font_data.insert(
        "emoji".to_owned(),
        Arc::new(FontData::from_blob(blob, font.index)),
    );
    definitions
        .families
        .insert(FontFamily::Proportional, vec!["emoji".to_owned()]);
    Some(Mutex::new(Fonts::new(TextOptions::default(), definitions)))
}

pub(super) fn rasterize(font: &EmojiFont, cluster: &str, size_px: f32) -> Option<RasterizedGlyph> {
    let mut fonts = font.fonts()?.lock().ok()?;
    // Also drops the bitmaps egui has already copied once the atlas fills up.
    fonts.begin_pass(TextOptions::default(), Default::default());
    let job = LayoutJob::simple_singleline(
        cluster.to_owned(),
        FontId::proportional(size_px),
        Color32::WHITE,
    );
    // One point per pixel: everything below is in the bitmap's own pixels.
    let galley = fonts.with_pixels_per_point(1.0).layout_job(job);
    let row = galley.rows.first()?;
    let inked: Vec<_> = row
        .glyphs
        .iter()
        .filter(|glyph| !glyph.uv_rect.is_nothing())
        .collect();
    // Anything the font lacks comes out as its monochrome "missing" box.
    if inked.is_empty() || inked.iter().any(|glyph| !glyph.is_color) {
        return None;
    }
    // Where each bitmap goes, from the pen on the baseline.
    let placed: Vec<_> = inked
        .iter()
        .map(|glyph| {
            let x = (glyph.pos.x + glyph.uv_rect.offset.x).round() as i32;
            let y = glyph.uv_rect.offset.y.round() as i32;
            (x, y, glyph.uv_rect.min, glyph.uv_rect.max)
        })
        .collect();
    let left = placed.iter().map(|&(x, ..)| x).min()?;
    let top = placed.iter().map(|&(_, y, ..)| y).min()?;
    let right = placed
        .iter()
        .map(|&(x, _, min, max)| x + i32::from(max[0] - min[0]))
        .max()?;
    let bottom = placed
        .iter()
        .map(|&(_, y, min, max)| y + i32::from(max[1] - min[1]))
        .max()?;
    let size = [(right - left) as usize, (bottom - top) as usize];
    let mut image = ColorImage::filled(size, Color32::TRANSPARENT);
    let atlas = fonts.image();
    for (x, y, min, max) in placed {
        for row in 0..usize::from(max[1] - min[1]) {
            for column in 0..usize::from(max[0] - min[0]) {
                let pixel = atlas[(usize::from(min[0]) + column, usize::from(min[1]) + row)];
                if pixel.a() != 0 {
                    image[((x - left) as usize + column, (y - top) as usize + row)] = pixel;
                }
            }
        }
    }
    Some(RasterizedGlyph {
        bitmap: GlyphBitmap {
            image,
            offset_px: vec2(left as f32, top as f32),
            is_color: true,
        },
        advance_px: row.size.x,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs wherever a color emoji family is installed, which includes every
    /// Mac and Windows machine.
    #[test]
    fn the_system_emoji_family_draws_sequences_as_one_picture() {
        // Exercises the preload thread and a caller racing it for the font.
        let font = EmojiFont::preload();
        if font.fonts().is_none() {
            return;
        }
        for cluster in ["😀", "👨‍👩‍👧", "👍🏽", "🇮🇳", "1️⃣"] {
            let glyph = rasterize(&font, cluster, 32.0).expect(cluster);
            assert!(glyph.bitmap.is_color);
            let [width, height] = glyph.bitmap.image.size;
            assert!((16..=64).contains(&width), "{cluster} is {width} wide");
            assert!((16..=64).contains(&height), "{cluster} is {height} tall");
            assert!((24.0..=48.0).contains(&glyph.advance_px), "{cluster}");
            assert!(
                glyph
                    .bitmap
                    .image
                    .pixels
                    .iter()
                    .any(|pixel| { pixel.r() != pixel.g() || pixel.g() != pixel.b() }),
                "{cluster} has no color"
            );
        }
        assert!(rasterize(&font, "\u{10FFFD}", 32.0).is_none());
    }
}
