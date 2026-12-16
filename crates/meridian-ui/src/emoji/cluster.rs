//! Keeps an emoji sequence whole wherever text is cut: cursors, deletion,
//! selection, section boundaries and truncation.
//!
//! Only emoji are held together. Other clusters, such as a Bengali consonant
//! with its vowel sign, keep editing one character at a time, as they do in
//! native text fields.

use egui::text::{ByteIndex, CCursor, CCursorRange, CharIndex, LayoutJob};
use egui::text_edit::TextEditOutput;
use egui::{Context, Galley, Response, TextBuffer, TextEdit, Ui, Widget};
use std::ops::Range;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation as _;

fn holds_together(grapheme: &str) -> bool {
    // A text or emoji selector belongs to its symbol even when the pair is
    // shown as text.
    super::is_emoji(grapheme)
        || (!grapheme.is_ascii() && grapheme.ends_with(['\u{FE0E}', '\u{FE0F}']))
}

/// The characters of the emoji sequence that has `index` strictly inside it.
fn around(text: &str, index: usize) -> Option<Range<usize>> {
    if text.is_ascii() {
        return None;
    }
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let chars = line.chars().count();
        if index < start + chars {
            for grapheme in line.graphemes(true) {
                let end = start + grapheme.chars().count();
                if index < end {
                    return (index > start && holds_together(grapheme)).then_some(start..end);
                }
                start = end;
            }
        }
        start += chars;
    }
    None
}

/// The nearest character index that does not fall inside an emoji sequence,
/// after it when `forward`.
pub(crate) fn boundary(text: &str, index: usize, forward: bool) -> usize {
    match around(text, index) {
        Some(sequence) if forward => sequence.end,
        Some(sequence) => sequence.start,
        None => index,
    }
}

/// A `TextEdit` buffer whose Backspace and Delete remove a whole emoji.
pub(crate) struct Editable<'a>(pub(crate) &'a mut String);

impl Editable<'_> {
    /// Deletes the character at `index`, with the rest of its emoji.
    fn delete_at(&mut self, index: usize) -> CCursor {
        let text = self.0.as_str();
        let sequence = around(text, index + 1)
            .or_else(|| around(text, index))
            .unwrap_or(index..index + 1);
        self.delete_selected_ccursor_range([
            CCursor::new(sequence.start),
            CCursor::new(sequence.end),
        ])
    }
}

impl TextBuffer for Editable<'_> {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        self.0
    }

    fn insert_text(&mut self, text: &str, char_index: CharIndex) -> usize {
        self.0.insert_text(text, char_index)
    }

    fn delete_char_range(&mut self, char_range: Range<CharIndex>) {
        self.0.delete_char_range(char_range);
    }

    fn delete_previous_char(&mut self, cursor: CCursor) -> CCursor {
        if cursor.index == CharIndex::ZERO {
            return cursor;
        }
        self.delete_at(cursor.index.0 - 1)
    }

    fn delete_next_char(&mut self, cursor: CCursor) -> CCursor {
        if cursor.index.0 >= self.0.chars().count() {
            return cursor;
        }
        self.delete_at(cursor.index.0)
    }

    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<Editable<'static>>()
    }
}

/// A `TextEdit` whose cursor never rests inside an emoji. Give it an
/// [`Editable`] buffer so that deleting keeps the emoji whole too.
pub(crate) struct Field<'a>(pub(crate) TextEdit<'a>);

impl Widget for Field<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        show(ui, self.0).response.response
    }
}

/// [`Field`] for callers that need the whole output.
pub(crate) fn show(ui: &mut Ui, edit: TextEdit<'_>) -> TextEditOutput {
    let (mut output, text) = edit.show_returning_text(ui);
    settle(ui.ctx(), &mut output, text.as_str());
    output
}

/// Moves a cursor that a key or a click left inside an emoji.
fn settle(context: &Context, output: &mut TextEditOutput, text: &str) {
    let id = output.response.response.id;
    let Some(range) = output.state.cursor.char_range() else {
        return;
    };
    let previous = context.data_mut(|data| data.get_temp::<CCursorRange>(id));
    if previous == Some(range) {
        return;
    }
    // A click only lands inside an emoji from its right half. Keys carry on
    // the way they were going.
    let pointer =
        output.response.response.is_pointer_button_down_on() || output.response.response.clicked();
    let settled = |cursor: CCursor, before: Option<CCursor>| {
        let forward = pointer || before.is_none_or(|before| cursor.index >= before.index);
        let mut moved = cursor;
        moved.index = CharIndex(boundary(text, cursor.index.0, forward));
        moved
    };
    let mut next = range;
    next.primary = settled(range.primary, previous.map(|range| range.primary));
    next.secondary = settled(range.secondary, previous.map(|range| range.secondary));
    context.data_mut(|data| data.insert_temp(id, next));
    if next != range {
        output.state.cursor.set_char_range(Some(next));
        output.state.clone().store(context, id);
        output.cursor_range = Some(next);
        context.request_repaint();
    }
}

/// `galley` with no place for a pointer to land inside an emoji, for text
/// whose selection egui keeps to itself.
///
/// The characters after a sequence's first take no width at its right edge,
/// which would hand the right half of the picture to the second character.
/// Moving them to its middle hands that half to whatever follows.
pub(crate) fn unsplittable(galley: &Arc<Galley>) -> Arc<Galley> {
    let mut moved: Option<Galley> = None;
    if !galley.text().is_ascii() {
        for (index, placed) in galley.rows.iter().enumerate() {
            let text: String = placed.row.glyphs.iter().map(|glyph| glyph.chr).collect();
            let mut column = 0;
            for grapheme in text.graphemes(true) {
                let chars = grapheme.chars().count();
                if chars > 1 && holds_together(grapheme) {
                    let galley = moved.get_or_insert_with(|| Galley::clone(galley));
                    let row = Arc::make_mut(&mut galley.rows[index].row);
                    let first = row.glyphs[column];
                    let middle = first.pos.x + first.advance_width * 0.5;
                    for glyph in &mut row.glyphs[column + 1..column + chars] {
                        if glyph.advance_width == 0.0 {
                            glyph.pos.x = middle;
                        }
                    }
                }
                column += chars;
            }
        }
    }
    moved.map_or_else(|| Arc::clone(galley), Arc::new)
}

/// Moves section boundaries out of emoji sequences. A highlighter that colors
/// one character at a time would otherwise break a family or a flag apart.
pub(crate) fn keep_sections_whole(job: &mut LayoutJob) {
    if job.text.is_ascii() || job.sections.len() < 2 {
        return;
    }
    let mut graphemes = job.text.grapheme_indices(true);
    let mut current = graphemes.next();
    let mut cut = 0;
    for section in &mut job.sections {
        let start = cut;
        let mut end = section.byte_range.end.0.max(start);
        while let Some((at, grapheme)) = current {
            if at + grapheme.len() < end {
                current = graphemes.next();
                continue;
            }
            if at < end && holds_together(grapheme) {
                end = at + grapheme.len();
            }
            break;
        }
        section.byte_range = ByteIndex(start)..ByteIndex(end);
        cut = end;
    }
    job.sections
        .retain(|section| section.byte_range.start < section.byte_range.end);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Color32, TextFormat};

    const FAMILY: &str = "👨‍👩‍👧";

    #[test]
    fn boundaries_skip_the_inside_of_a_sequence() {
        let text = format!("a\n{FAMILY}b");
        // `a`, newline, five characters of family, `b`.
        for inside in 3..7 {
            assert_eq!(boundary(&text, inside, true), 7, "{inside}");
            assert_eq!(boundary(&text, inside, false), 2, "{inside}");
        }
        for edge in [0, 1, 2, 7, 8, 9] {
            assert_eq!(boundary(&text, edge, true), edge);
        }
        assert_eq!(
            boundary("কি", 1, true),
            1,
            "other scripts edit by character"
        );
        assert_eq!(boundary("✔︎", 1, false), 0);
    }

    #[test]
    fn deletion_takes_the_whole_emoji_from_either_side() {
        for (cursor, backspace, expected) in [
            (6, true, "ab"),
            (3, true, "ab"),
            (1, false, "ab"),
            (4, false, "ab"),
            (1, true, "👨‍👩‍👧b"),
            (6, false, "a👨‍👩‍👧"),
            (0, true, "a👨‍👩‍👧b"),
            (7, false, "a👨‍👩‍👧b"),
        ] {
            let mut text = format!("a{FAMILY}b");
            let mut buffer = Editable(&mut text);
            if backspace {
                buffer.delete_previous_char(CCursor::new(cursor));
            } else {
                buffer.delete_next_char(CCursor::new(cursor));
            }
            assert_eq!(text, expected, "{cursor} backspace={backspace}");
        }
    }

    #[test]
    fn sections_never_cut_an_emoji() {
        // A new color at every character: the worst a highlighter can do.
        let text = format!("x {FAMILY}🇮🇳 1️⃣ é");
        let mut job = LayoutJob::default();
        for (at, ch) in text.chars().enumerate() {
            let color = [Color32::WHITE, Color32::RED][at % 2];
            job.append(
                ch.encode_utf8(&mut [0; 4]),
                0.0,
                TextFormat::simple(Default::default(), color),
            );
        }
        assert_eq!(job.sections.len(), text.chars().count());
        keep_sections_whole(&mut job);
        let pieces: Vec<&str> = job
            .sections
            .iter()
            .map(|section| &job.text[section.byte_range.start.0..section.byte_range.end.0])
            .collect();
        assert_eq!(pieces.concat(), text);
        for emoji in [FAMILY, "🇮🇳", "1️⃣"] {
            assert!(pieces.contains(&emoji), "{emoji} in {pieces:?}");
        }
    }
}
