//! What a window put on the clipboard.

use egui::{Event, OutputCommand};
use egui_kittest::Harness;

/// What the copy shortcut puts on the clipboard.
pub fn copied<State>(view: &mut Harness<'_, State>) -> Vec<String> {
    view.event(Event::Copy);
    view.step();
    view.output()
        .platform_output
        .commands
        .iter()
        .filter_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}
