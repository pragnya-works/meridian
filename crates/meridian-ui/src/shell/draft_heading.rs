//! The question and the project above a new thread's composer, spaced as the
//! website's hero shows them.

use egui::{Align, Layout, RichText, Ui, vec2};
use meridian_core::domain::Project;

use crate::theme;
use crate::widgets::{self, Icon};

const HEADING_ROW: f32 = 32.0;
const PROJECT_ROW: f32 = 20.0;

pub(super) fn show(ui: &mut Ui, project: &Project) {
    // The gaps below are the whole distance between the three.
    let spacing = std::mem::replace(&mut ui.spacing_mut().item_spacing.y, 0.0);
    row(ui, HEADING_ROW, false, |ui| {
        ui.add_space(8.0);
        ui.label(
            RichText::new("What should we build?")
                .font(theme::medium(24.0))
                .color(theme::text_strong()),
        );
    });
    ui.add_space(18.0);
    row(ui, PROJECT_ROW, true, |ui| {
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.x = 6.0;
        widgets::icon(ui, Icon::Folder, widgets::ICON_INLINE, theme::text_faint());
        widgets::truncated(
            ui,
            RichText::new(&project.title)
                .font(theme::medium(13.0))
                .color(theme::text_muted()),
        )
        .on_hover_text(&project.title);
        widgets::path_label(
            ui,
            &project.workspace_root,
            theme::mono(12.0),
            theme::text_faint(),
        );
    });
    ui.add_space(30.0);
    ui.spacing_mut().item_spacing.y = spacing;
}

/// One line of exactly `height`, unless it has to wrap.
fn row(ui: &mut Ui, height: f32, wrap: bool, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), height),
        Layout::left_to_right(Align::Center).with_main_wrap(wrap),
        |ui| {
            ui.spacing_mut().interact_size.y = height;
            ui.set_min_height(height);
            add(ui);
        },
    );
}
