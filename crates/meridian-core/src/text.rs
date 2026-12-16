//! Cutting text to a length without tearing what a reader sees as one
//! character: an emoji sequence, a flag, or a letter with its marks.

use unicode_segmentation::UnicodeSegmentation as _;

/// The longest start of `text` that is whole and at most `max_chars` long.
pub fn prefix(text: &str, max_chars: usize) -> &str {
    let mut chars = 0;
    for (at, grapheme) in text.grapheme_indices(true) {
        chars += grapheme.chars().count();
        if chars > max_chars {
            return &text[..at];
        }
    }
    text
}

/// The longest end of `text` that is whole and at most `max_chars` long.
pub fn suffix(text: &str, max_chars: usize) -> &str {
    let mut chars = 0;
    for (at, grapheme) in text.grapheme_indices(true).rev() {
        chars += grapheme.chars().count();
        if chars > max_chars {
            return &text[at + grapheme.len()..];
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_never_lands_inside_a_character() {
        let text = "a👨‍👩‍👧🇮🇳e\u{301}b";
        for (max, start, end) in [
            (0, "", ""),
            (1, "a", "b"),
            (2, "a", "b"),
            (3, "a", "e\u{301}b"),
            (4, "a", "e\u{301}b"),
            (5, "a", "🇮🇳e\u{301}b"),
            (6, "a👨‍👩‍👧", "🇮🇳e\u{301}b"),
            (8, "a👨‍👩‍👧🇮🇳", "🇮🇳e\u{301}b"),
            (10, "a👨‍👩‍👧🇮🇳e\u{301}", "👨‍👩‍👧🇮🇳e\u{301}b"),
            (11, text, text),
            (usize::MAX, text, text),
        ] {
            assert_eq!(prefix(text, max), start, "prefix {max}");
            assert_eq!(suffix(text, max), end, "suffix {max}");
        }
        assert_eq!(prefix("", 3), "");
        assert_eq!(suffix("", 3), "");
    }
}
