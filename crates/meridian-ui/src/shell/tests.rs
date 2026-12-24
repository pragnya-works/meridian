use super::derive_title;

#[test]
fn titles_come_from_the_first_line_and_stop_at_a_word() {
    assert_eq!(
        derive_title("\n  Fix the   login bug\nmore detail"),
        "Fix the login bug"
    );
    let long =
        "Refactor the provider registry so that every adapter reports capabilities consistently";
    let title = derive_title(long);
    assert!(title.ends_with('…'));
    assert!(title.chars().count() <= 56);
    assert!(long.starts_with(title.trim_end_matches('…')));
    assert_eq!(derive_title("   "), "New thread");
}
