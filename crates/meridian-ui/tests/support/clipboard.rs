use egui::{Event, OutputCommand};
use egui_kittest::Harness;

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
