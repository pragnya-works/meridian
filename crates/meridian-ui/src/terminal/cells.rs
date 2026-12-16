//! What a run of screen cells shows. The screen gives each part of a family,
//! a flag or a skin tone its own cell, and pty output can name characters no
//! font has; both are settled here before a cell is painted.

use crate::emoji;
use egui::{Color32, FontId, Ui};
use unicode_segmentation::UnicodeSegmentation as _;

/// The text of the cell at `col`, joined with the cells after it that finish
/// the same emoji, and the column that follows. The screen gives each part of
/// a family, a flag or a skin tone its own cell.
pub(super) fn cluster_at(screen: &vt100::Screen, row: u16, col: u16, cols: u16) -> (String, u16) {
    let Some(cell) = screen.cell(row, col) else {
        return (String::new(), col + 1);
    };
    let width = |cell: &vt100::Cell| if cell.is_wide() { 2 } else { 1 };
    let mut text = cell.contents().to_owned();
    let mut next = col + width(cell);
    let flag_letter = |c: char| matches!(c, '\u{1F1E6}'..='\u{1F1FF}');
    while !text.is_ascii() && next < cols {
        let Some(cell) = screen.cell(row, next).filter(|cell| cell.has_contents()) else {
            break;
        };
        // Only these can finish an emoji; most cells need no closer look.
        let may_join = text.ends_with('\u{200D}')
            || cell.contents().starts_with(|c| match c {
                '\u{1F3FB}'..='\u{1F3FF}' => true,
                c => flag_letter(c) && text.starts_with(flag_letter),
            });
        if !may_join {
            break;
        }
        let joined = format!("{text}{}", cell.contents());
        if joined.graphemes(true).nth(1).is_some() || !emoji::is_emoji(&joined) {
            break;
        }
        text = joined;
        next += width(cell);
    }
    (text, next)
}

/// Text ready to paint in the cells it was given.
pub(super) struct Shown {
    pub text: String,
    pub font: FontId,
    /// A color emoji, which a synthetic bold would only blur.
    pub picture: bool,
}

/// `contents` as it can be drawn in `font` within `room` points.
pub(super) fn shown(ui: &Ui, mut contents: String, font: &FontId, room: f32) -> Shown {
    let picture = emoji::is_emoji(&contents);
    let mut font = font.clone();
    ui.fonts_mut(|fonts| {
        if picture {
            // An emoji can be wider than the cells it was given.
            let wide = fonts
                .layout_no_wrap(contents.clone(), font.clone(), Color32::PLACEHOLDER)
                .size()
                .x;
            if wide > room {
                font.size *= room / wide;
            }
        } else if !fonts.has_glyphs(&font, &contents) {
            // Pty output is arbitrary Unicode. Missing glyphs must become
            // replacement characters; they must never panic the desktop UI.
            let replacement = if fonts.has_glyph(&font, '\u{FFFD}') {
                '\u{FFFD}'
            } else {
                '?'
            };
            contents = contents
                .chars()
                .map(|c| {
                    // Fonts have no glyphs of their own for presentation
                    // selectors, which only pick a style for their symbol.
                    if c.is_control()
                        || matches!(c, '\u{FE0E}' | '\u{FE0F}')
                        || fonts.has_glyph(&font, c)
                    {
                        c
                    } else {
                        replacement
                    }
                })
                .collect();
        }
    });
    Shown {
        text: contents,
        font,
        picture,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_split_across_cells_are_joined_again() {
        let text = "👨‍👩‍👧x👍🏽🇮🇳🇮🇳1️⃣❤️ab";
        let mut parser = vt100::Parser::new(
            1.try_into().expect("nonzero"),
            40.try_into().expect("nonzero"),
            0,
        );
        parser.process(text.as_bytes());
        let mut found = Vec::new();
        let mut col = 0;
        while col < 40 {
            let (contents, next) = cluster_at(parser.screen(), 0, col, 40);
            if !contents.is_empty() {
                found.push((contents, next - col));
            }
            col = next;
        }
        let expected = [
            ("👨‍👩‍👧", 6),
            ("x", 1),
            ("👍🏽", 4),
            ("🇮🇳", 2),
            ("🇮🇳", 2),
            ("1️⃣", 2),
            ("❤️", 2),
            ("a", 1),
            ("b", 1),
        ];
        assert_eq!(
            found
                .iter()
                .map(|(text, width)| (text.as_str(), *width))
                .collect::<Vec<_>>(),
            expected
        );
    }
}
