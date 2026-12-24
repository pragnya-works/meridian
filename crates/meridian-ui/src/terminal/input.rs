use super::{CellPoint, Terminal, TerminalAction};
use egui::{Key, Ui};
use vt100::MouseProtocolEncoding;

impl Terminal {
    pub(super) fn send_mouse(
        &self,
        button: u8,
        point: CellPoint,
        press: bool,
        modifiers: egui::Modifiers,
        actions: &mut Vec<TerminalAction>,
    ) {
        let encoding = self.parser.screen().mouse_protocol_encoding();
        let x = point.col + 1;
        let y = point.row + 1;
        let mut modifier_bits = 0;
        if modifiers.shift {
            modifier_bits += 4;
        }
        if modifiers.alt {
            modifier_bits += 8;
        }
        if modifiers.ctrl {
            modifier_bits += 16;
        }
        let button = button + modifier_bits;
        let bytes = match encoding {
            MouseProtocolEncoding::Sgr => {
                format!("\x1b[<{button};{x};{y}{}", if press { 'M' } else { 'm' }).into_bytes()
            }
            MouseProtocolEncoding::Default | MouseProtocolEncoding::Utf8 => {
                let button = if press { button } else { 3 + modifier_bits };
                let encode_coord =
                    |coord: u16| -> u8 { u8::try_from(coord.saturating_add(32)).unwrap_or(255) };
                let mut bytes = vec![
                    0x1b,
                    b'[',
                    b'M',
                    button + 32,
                    encode_coord(x),
                    encode_coord(y),
                ];
                if bytes[3] == b'\x7f' {
                    bytes[3] = 0;
                }
                bytes
            }
        };
        actions.push(TerminalAction::Input(bytes));
    }

    pub(super) fn keyboard(&mut self, ui: &Ui, actions: &mut Vec<TerminalAction>) {
        let screen = self.parser.screen();
        let application_cursor = screen.application_cursor();
        let bracketed = screen.bracketed_paste();
        let events = ui.input(|input| input.events.clone());
        for event in events {
            match event {
                egui::Event::Copy if cfg!(target_os = "macos") => {
                    if let Some(text) = self.selected_text() {
                        ui.ctx().copy_text(text);
                    }
                }
                egui::Event::Text(text) => {
                    actions.push(TerminalAction::Input(text.into_bytes()));
                }
                egui::Event::Paste(text) => {
                    let mut bytes = Vec::with_capacity(text.len() + 12);
                    if bracketed {
                        bytes.extend_from_slice(b"\x1b[200~");
                    }
                    bytes.extend_from_slice(text.as_bytes());
                    if bracketed {
                        bytes.extend_from_slice(b"\x1b[201~");
                    }
                    actions.push(TerminalAction::Input(bytes));
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let copy = if cfg!(target_os = "macos") {
                        modifiers.mac_cmd && matches!(key, Key::C)
                    } else {
                        modifiers.ctrl && modifiers.shift && matches!(key, Key::C)
                    };
                    if copy {
                        if let Some(text) = self.selected_text() {
                            ui.ctx().copy_text(text);
                        }
                        continue;
                    }
                    let paste = if cfg!(target_os = "macos") {
                        modifiers.mac_cmd && matches!(key, Key::V)
                    } else {
                        modifiers.ctrl && modifiers.shift && matches!(key, Key::V)
                    };
                    if paste {
                        continue;
                    }
                    if let Some(bytes) = key_bytes(key, modifiers, application_cursor) {
                        actions.push(TerminalAction::Input(bytes));
                    }
                }
                _ => {}
            }
        }
    }
}

pub(super) fn focus_slot() -> egui::Id {
    egui::Id::unique("terminal-keyboard")
}

pub(crate) fn has_keyboard(context: &egui::Context) -> bool {
    let noted = context.data(|data| data.get_temp::<Option<egui::Id>>(focus_slot()));
    let focused = context.memory(|memory| memory.focused());
    focused.is_some() && noted.flatten() == focused
}

pub(super) fn key_bytes(
    key: Key,
    modifiers: egui::Modifiers,
    application_cursor: bool,
) -> Option<Vec<u8>> {
    let ctrl = modifiers.ctrl;
    let alt = modifiers.alt;
    let shift = modifiers.shift;
    let mut bytes = match key {
        Key::Enter => vec![b'\r'],
        Key::Backspace => vec![0x7f],
        Key::Tab => {
            if shift {
                b"\x1b[Z".to_vec()
            } else {
                vec![b'\t']
            }
        }
        Key::Escape => vec![0x1b],
        Key::ArrowUp => cursor_key(b'A', application_cursor, modifiers),
        Key::ArrowDown => cursor_key(b'B', application_cursor, modifiers),
        Key::ArrowRight => cursor_key(b'C', application_cursor, modifiers),
        Key::ArrowLeft => cursor_key(b'D', application_cursor, modifiers),
        Key::Home => modified_key(b'H', modifiers),
        Key::End => modified_key(b'F', modifiers),
        Key::PageUp => modified_key(b'5', modifiers),
        Key::PageDown => modified_key(b'6', modifiers),
        Key::Delete => modified_key(b'3', modifiers),
        Key::Insert => modified_key(b'2', modifiers),
        Key::A if ctrl => vec![1],
        Key::B if ctrl => vec![2],
        Key::C if ctrl => vec![3],
        Key::D if ctrl => vec![4],
        Key::E if ctrl => vec![5],
        Key::F if ctrl => vec![6],
        Key::G if ctrl => vec![7],
        Key::H if ctrl => vec![8],
        Key::I if ctrl => vec![9],
        Key::J if ctrl => vec![10],
        Key::K if ctrl => vec![11],
        Key::L if ctrl => vec![12],
        Key::M if ctrl => vec![13],
        Key::N if ctrl => vec![14],
        Key::O if ctrl => vec![15],
        Key::P if ctrl => vec![16],
        Key::Q if ctrl => vec![17],
        Key::R if ctrl => vec![18],
        Key::S if ctrl => vec![19],
        Key::T if ctrl => vec![20],
        Key::U if ctrl => vec![21],
        Key::V if ctrl => vec![22],
        Key::W if ctrl => vec![23],
        Key::X if ctrl => vec![24],
        Key::Y if ctrl => vec![25],
        Key::Z if ctrl => vec![26],
        _ => return None,
    };
    if alt {
        bytes.insert(0, 0x1b);
    }
    Some(bytes)
}

fn cursor_key(final_byte: u8, application_cursor: bool, modifiers: egui::Modifiers) -> Vec<u8> {
    if modifiers.shift || modifiers.ctrl || modifiers.alt {
        return modified_key(final_byte, modifiers);
    }
    if application_cursor {
        vec![0x1b, b'O', final_byte]
    } else {
        vec![0x1b, b'[', final_byte]
    }
}

fn modified_key(number_or_final: u8, modifiers: egui::Modifiers) -> Vec<u8> {
    let mut modifier = 1;
    if modifiers.shift {
        modifier += 1;
    }
    if modifiers.alt {
        modifier += 2;
    }
    if modifiers.ctrl {
        modifier += 4;
    }
    let final_byte = match number_or_final {
        b'2' | b'3' | b'5' | b'6' => b'~',
        final_byte => final_byte,
    };
    if final_byte == b'~' {
        format!("\x1b[{number_or_final};{modifier}~").into_bytes()
    } else if modifier == 1 {
        vec![0x1b, b'[', final_byte]
    } else {
        format!("\x1b[1;{modifier}{}", final_byte as char).into_bytes()
    }
}
