//! Emoji are drawn by the machine's own emoji font, in every font family.
//! The assertions read the galleys egui paints from, after `theme::install`.
#![cfg(target_os = "macos")]

use egui::epaint::text::Galley;
use egui::{Color32, Context, FontId, RawInput};
use meridian_ui::theme;
use std::sync::Arc;

fn context() -> Context {
    let context = Context::default();
    theme::install(&context);
    // Fonts and rasterizers take effect at the start of a pass.
    pass(&context, |_| {});
    context
}

/// One frame with nothing painting it.
fn pass(context: &Context, body: impl FnMut(&mut egui::Ui)) {
    let mut output = context.run_ui(RawInput::default(), body);
    output.textures_delta.clear();
}

fn layout(context: &Context, text: &str, font: FontId) -> Arc<Galley> {
    let mut galley = None;
    pass(context, |ui| {
        galley = Some(ui.fonts_mut(|fonts| {
            fonts.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
        }));
    });
    galley.expect("the pass ran")
}

/// How many color bitmaps the galley paints.
fn color_glyphs(galley: &Galley) -> usize {
    galley
        .rows
        .iter()
        .flat_map(|row| row.glyphs.iter())
        .filter(|glyph| glyph.is_color && !glyph.uv_rect.is_nothing())
        .count()
}

fn fonts() -> [FontId; 4] {
    [
        theme::body(14.0),
        theme::medium(13.0),
        theme::semibold(17.0),
        theme::mono(12.5),
    ]
}

#[test]
fn every_emoji_sequence_is_one_color_glyph_in_every_family() {
    let context = context();
    for cluster in [
        "👋",
        "🦜",
        "😀",
        "✅",
        "⭐",
        "❤️",
        "⚠️",
        "©️",
        "👍🏽",
        "☝🏻",
        "👨‍👩‍👧‍👦",
        "👩🏽‍💻",
        "🏳️‍🌈",
        "❤‍🔥",
        "🇮🇳",
        "🇸",
        "🏴󠁧󠁢󠁥󠁮󠁧󠁿",
        "1️⃣",
        "#️⃣",
        "*️⃣",
        "🛠",
        "🚶‍➡️",
    ] {
        for font in fonts() {
            let galley = layout(&context, cluster, font.clone());
            assert_eq!(color_glyphs(&galley), 1, "{cluster:?} in {font:?}");
            // Cursors and selections count characters.
            let glyphs: usize = galley.rows.iter().map(|row| row.glyphs.len()).sum();
            assert_eq!(glyphs, cluster.chars().count(), "{cluster:?}");
            assert_eq!(galley.text(), cluster);
        }
    }
}

#[test]
fn text_presentation_and_plain_text_stay_tinted_outlines() {
    let context = context();
    for text in [
        "a",
        "1",
        "#",
        "*",
        "©",
        "®",
        "™",
        "→",
        "✔",
        "♥",
        "☺",
        "⚠",
        "❤︎",
        "😀︎",
        "⌘",
        "─",
        "⠋",
        "a\u{FE0F}",
        "1\u{FE0F}",
        "日本",
        "বাংলা",
    ] {
        for font in fonts() {
            let galley = layout(&context, text, font.clone());
            assert_eq!(color_glyphs(&galley), 0, "{text:?} in {font:?}");
        }
    }
}

#[test]
fn emoji_sit_inside_their_row_and_take_room() {
    let context = context();
    for size in [8.0, 12.0, 14.0, 17.0, 24.0, 64.0] {
        let galley = layout(&context, "a😀b", theme::body(size));
        let glyphs = &galley.rows[0].glyphs;
        let emoji = &glyphs[1];
        assert!(
            (size..=size * 1.4).contains(&emoji.advance_width),
            "advance {} at {size}",
            emoji.advance_width
        );
        assert!(emoji.uv_rect.size.x <= emoji.advance_width + 3.0);
        assert!(glyphs[2].pos.x >= glyphs[1].pos.x + emoji.advance_width - 1.0);
    }
}

#[test]
fn a_pathological_cluster_neither_panics_nor_draws_a_giant_bitmap() {
    let context = context();
    let zalgo = format!("😀{}", "\u{0301}".repeat(10_000));
    let chain = "👨\u{200D}".repeat(500);
    for text in [zalgo, chain, "\u{FE0F}".to_owned(), "\u{20E3}".to_owned()] {
        let galley = layout(&context, &text, theme::body(14.0));
        assert_eq!(galley.text(), text);
    }
    layout(&context, "😀", theme::body(4_000.0));
    layout(&context, "😀", theme::body(0.1));
}

#[test]
fn emoji_wrap_and_truncate_without_splitting_a_bitmap() {
    let context = context();
    let text = "👨‍👩‍👧‍👦".repeat(12);
    pass(&context, |ui| {
        let mut job =
            egui::text::LayoutJob::simple(text.clone(), theme::body(14.0), Color32::WHITE, 60.0);
        let wrapped = ui.fonts_mut(|fonts| fonts.layout_job(job.clone()));
        assert!(wrapped.rows.len() > 1);
        assert_eq!(color_glyphs(&wrapped), 12);
        for row in &wrapped.rows {
            assert!(
                row.glyphs[0].advance_width > 0.0,
                "a row starts mid-sequence"
            );
        }
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let cut = ui.fonts_mut(|fonts| fonts.layout_job(job));
        assert!(cut.elided);
        assert_eq!(cut.rows[0].glyphs.last().map(|glyph| glyph.chr), Some('…'));
        assert!(color_glyphs(&cut) >= 1);
    });
}
