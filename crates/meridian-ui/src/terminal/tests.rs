use super::canvas::indexed;
use super::input::key_bytes;
use egui::Key;
#[test]
fn control_keys_use_terminal_byte_values() {
    assert_eq!(
        key_bytes(Key::C, egui::Modifiers::CTRL, false),
        Some(vec![3])
    );
    assert_eq!(
        key_bytes(Key::Enter, egui::Modifiers::NONE, false),
        Some(vec![b'\r'])
    );
    assert_eq!(
        key_bytes(Key::Backspace, egui::Modifiers::NONE, false),
        Some(vec![0x7f])
    );
}

#[test]
fn cursor_keys_follow_application_mode() {
    assert_eq!(
        key_bytes(Key::ArrowUp, egui::Modifiers::NONE, false),
        Some(b"\x1b[A".to_vec())
    );
    assert_eq!(
        key_bytes(Key::ArrowUp, egui::Modifiers::NONE, true),
        Some(b"\x1bOA".to_vec())
    );
}

#[test]
fn ansi_indexes_cover_truecolor_fallbacks() {
    assert_ne!(indexed(1, true), indexed(9, true));
    assert_ne!(indexed(196, true), indexed(15, true));
}
