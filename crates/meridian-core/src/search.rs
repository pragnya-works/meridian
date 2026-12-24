use crate::text::{prefix, suffix};

pub const MAX_QUERY_BYTES: usize = 256;
const EXCERPT_BEFORE: usize = 32;
const EXCERPT_AFTER: usize = 96;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchQuery {
    words: Vec<String>,
}

impl SearchQuery {
    pub fn parse(query: &str) -> Option<Self> {
        let mut words: Vec<String> = query.split_whitespace().map(lowered).collect();
        words.sort_unstable();
        words.dedup();
        (!words.is_empty()).then_some(Self { words })
    }

    pub fn starts_words(&self, text: &str) -> bool {
        let text = lowered(text);
        self.words
            .iter()
            .all(|word| text.split_whitespace().any(|part| part.starts_with(word)))
    }

    pub fn find(&self, text: &str, buffer: &mut String) -> Option<usize> {
        buffer.clear();
        fold_into(buffer, text);
        let mut first = usize::MAX;
        for word in &self.words {
            first = first.min(buffer.find(word.as_str())?);
        }
        Some(offset_in(text, first))
    }
}

fn lowered(text: &str) -> String {
    let mut lowered = String::with_capacity(text.len());
    fold_into(&mut lowered, text);
    lowered
}

fn fold_into(buffer: &mut String, mut text: &str) {
    while !text.is_empty() {
        let ascii = text.bytes().position(|byte| !byte.is_ascii());
        let (run, rest) = text.split_at(ascii.unwrap_or(text.len()));
        let start = buffer.len();
        buffer.push_str(run);
        buffer[start..].make_ascii_lowercase();
        let mut rest = rest.chars();
        if let Some(character) = rest.next() {
            buffer.extend(folded(character));
        }
        text = rest.as_str();
    }
}

fn folded(character: char) -> impl Iterator<Item = char> {
    character
        .to_lowercase()
        .map(|lower| if lower == 'ς' { 'σ' } else { lower })
}

fn offset_in(text: &str, offset: usize) -> usize {
    let mut lowered = 0;
    for (at, character) in text.char_indices() {
        lowered += folded(character).map(char::len_utf8).sum::<usize>();
        if lowered > offset {
            return at;
        }
    }
    text.len()
}

pub fn excerpt(text: &str, at: usize) -> String {
    let before = suffix(&text[..at], EXCERPT_BEFORE);
    let after = prefix(&text[at..], EXCERPT_AFTER);
    let shown = &text[at - before.len()..at + after.len()];
    let mut excerpt = String::new();
    if before.len() < at {
        excerpt.push('…');
    }
    for (index, word) in shown.split_whitespace().enumerate() {
        if index > 0 {
            excerpt.push(' ');
        }
        excerpt.push_str(word);
    }
    if at + after.len() < text.len() {
        excerpt.push('…');
    }
    excerpt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(query: &str, text: &str) -> Option<usize> {
        SearchQuery::parse(query)?.find(text, &mut String::new())
    }

    #[test]
    fn every_word_must_occur_in_either_case_and_any_order() {
        let text = "Fix the Login page";
        for query in ["login", "LOGIN fix", "page  the", "ogi", " fix "] {
            assert!(find(query, text).is_some(), "{query:?}");
        }
        for query in ["logout", "fix logout", "loginpage"] {
            assert_eq!(find(query, text), None, "{query:?}");
        }
        assert_eq!(find("page login", text), Some(8));
        assert_eq!(SearchQuery::parse(""), None);
        assert_eq!(SearchQuery::parse(" \n\t "), None);
    }

    #[test]
    fn words_of_a_name_match_from_their_start() {
        let starts = |query, text| SearchQuery::parse(query).unwrap().starts_words(text);
        for query in ["open", "Fold", "f op", "open folder"] {
            assert!(starts(query, "Open folder"), "{query:?}");
        }
        for query in ["old", "pen", "open files", "openfolder"] {
            assert!(!starts(query, "Open folder"), "{query:?}");
        }
    }

    #[test]
    fn case_is_ignored_beyond_ascii() {
        assert!(find("ÉCOLE", "à l'école").is_some());
        assert!(find("привет", "ПРИВЕТ").is_some());
        assert!(find("σοφία", "ΣΟΦΊΑ").is_some());
        assert!(find("ΟΔΟΣ", "η οδος").is_some());
        assert!(find("οδος", "η οδοσ").is_some());
        assert!(find("नमस्ते", "कहो नमस्ते").is_some());
    }

    #[test]
    fn folding_by_runs_matches_folding_each_character() {
        for character in '\0'..=char::MAX {
            let text = format!("Ab{character}{character}Cd");
            let each: String = text.chars().flat_map(folded).collect();
            assert_eq!(lowered(&text), each, "{character:?}");
        }
    }

    #[test]
    fn the_match_is_placed_in_the_text_as_it_was_written() {
        let text = "İİİ needle 🇮🇳";
        assert_eq!(find("needle", text), text.find("needle"));
        assert_eq!(find("🇮🇳", text), text.find('🇮'));
        assert_eq!(find("i\u{307}", text), Some(0));
    }

    #[test]
    fn an_excerpt_is_one_line_around_the_match() {
        let text = "short\n\n  needle\there";
        let at = find("needle", text).unwrap();
        assert_eq!(excerpt(text, at), "short needle here");

        let text = format!("{}needle{}", "a ".repeat(60), " b".repeat(120));
        let at = find("needle", &text).unwrap();
        let shown = excerpt(&text, at);
        assert!(shown.starts_with('…') && shown.ends_with('…'), "{shown}");
        assert!(shown.contains("needle"));
        assert!(shown.chars().count() <= EXCERPT_BEFORE + EXCERPT_AFTER + 2);

        let family = "👨‍👩‍👧";
        let text = format!("{}needle{}", family.repeat(30), family.repeat(30));
        let shown = excerpt(&text, find("needle", &text).unwrap());
        let inside = shown.trim_matches('…').replace("needle", "");
        assert_eq!(inside.replace(family, ""), "", "{shown}");
        assert_eq!(excerpt("", 0), "");
    }
}
