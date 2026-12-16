//! Apple Color Emoji through CoreText, which knows the font's own shaping
//! tables and bitmap formats, mirrored glyphs included.

use egui::epaint::text::{GlyphBitmap, RasterizedGlyph};
use egui::{ColorImage, vec2};
use objc2::rc::autoreleasepool;
use objc2_core_foundation::{CFAttributedString, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_graphics::CGContext;
use objc2_core_text::{CTFont, CTLine, CTRun, kCTFontAttributeName};

const POSTSCRIPT_NAME: &str = "AppleColorEmoji";

pub(super) fn rasterize(cluster: &str, size_px: f32) -> Option<RasterizedGlyph> {
    autoreleasepool(|_| {
        let line = line(cluster, size_px)?;
        // SAFETY: the out parameters are allowed to be null.
        let advance = unsafe {
            line.typographic_bounds(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        // SAFETY: a null context measures with default settings.
        let ink = unsafe { line.image_bounds(None) };
        // One pixel of room on every side for antialiasing.
        let left = ink.origin.x.floor() - 1.0;
        let bottom = ink.origin.y.floor() - 1.0;
        let right = (ink.origin.x + ink.size.width).ceil() + 1.0;
        let top = (ink.origin.y + ink.size.height).ceil() + 1.0;
        if ink.size.width <= 0.0 || ink.size.height <= 0.0 || advance <= 0.0 {
            return None;
        }
        let image = draw(&line, right - left, top - bottom, -left, -bottom)?;
        Some(RasterizedGlyph {
            bitmap: GlyphBitmap {
                image,
                // From the pen on the baseline, with y growing downwards.
                offset_px: vec2(left as f32, -top as f32),
                is_color: true,
            },
            advance_px: advance as f32,
        })
    })
}

/// `cluster` set in the emoji font, or `None` if CoreText had to borrow
/// another font for any of it.
fn line(cluster: &str, size_px: f32) -> Option<CFRetained<CTLine>> {
    let name = CFString::from_static_str(POSTSCRIPT_NAME);
    // SAFETY: a null matrix is the identity.
    let font = unsafe { CTFont::with_name(&name, f64::from(size_px), std::ptr::null()) };
    // SAFETY: `kCTFontAttributeName` is a constant CoreText exports.
    let key = unsafe { kCTFontAttributeName };
    let attributes = CFDictionary::<CFString, CFType>::from_slices(&[key], &[font.as_ref()]);
    let text = CFString::from_str(cluster);
    // SAFETY: the dictionary maps an attribute name to the value it expects.
    let text = unsafe { CFAttributedString::new(None, Some(&text), Some(attributes.as_ref())) }?;
    // SAFETY: `text` is a valid attributed string.
    let line = unsafe { CTLine::with_attributed_string(&text) };
    // SAFETY: a line always has a run array.
    let runs = unsafe { line.glyph_runs() };
    // SAFETY: `CTLineGetGlyphRuns` returns an array of `CTRun`.
    let runs = unsafe { runs.cast_unchecked::<CTRun>() };
    let own = !runs.is_empty() && runs.iter().all(|run| is_emoji_font(&run));
    own.then_some(line)
}

fn is_emoji_font(run: &CTRun) -> bool {
    // SAFETY: a run always has attributes.
    let attributes = unsafe { run.attributes() };
    // SAFETY: run attributes are keyed by strings.
    let attributes = unsafe { attributes.cast_unchecked::<CFString, CFType>() };
    // SAFETY: `kCTFontAttributeName` is a constant CoreText exports.
    let font = attributes.get(unsafe { kCTFontAttributeName });
    font.and_then(|font| font.downcast::<CTFont>().ok())
        // SAFETY: a font always has a PostScript name.
        .is_some_and(|font| unsafe { font.post_script_name() }.to_string() == POSTSCRIPT_NAME)
}

fn draw(line: &CTLine, width: f64, height: f64, x: f64, y: f64) -> Option<ColorImage> {
    let image = crate::preview::macos::raster(width as usize, height as usize, |context, _| {
        CGContext::set_text_position(Some(context), x, y);
        // SAFETY: the context is a live bitmap context.
        unsafe { line.draw(context) };
    })?;
    // A sequence the font cannot draw leaves the canvas empty.
    image
        .pixels
        .iter()
        .any(|pixel| pixel.a() != 0)
        .then_some(image)
}
