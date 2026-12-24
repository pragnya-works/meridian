use super::brain_fill;
use super::choice::find_ignoring_case;

#[test]
fn matches_ignore_case_and_keep_byte_ranges_on_the_original_text() {
    let title = "Claude Sonnet 4.5";
    assert_eq!(find_ignoring_case(title, "sonnet"), Some((7, 13)));
    assert_eq!(&title[7..13], "Sonnet");
    assert_eq!(find_ignoring_case("Café Model", "é m"), Some((3, 7)));
    assert_eq!(find_ignoring_case(title, "  "), None);
    assert_eq!(find_ignoring_case(title, "opus"), None);
}

#[test]
fn the_brain_fills_from_a_visible_floor_to_full() {
    assert_eq!(brain_fill(0, 7), 0.4);
    assert_eq!(brain_fill(6, 7), 1.0);
    assert!((1..7).all(|level| brain_fill(level, 7) > brain_fill(level - 1, 7)));
    assert_eq!(brain_fill(0, 1), 1.0);
}
