//! The thread view's right side panel, its terminal or changed files, and
//! where it goes relative to the composer.

use super::Shell;
use crate::model::ConnectionState;
use crate::theme;
use egui::{Frame, IdSalt, Panel, PanelState, Ui};
use meridian_core::domain::Thread;
use meridian_core::ids::ThreadId;

const SIDE_PANEL: &str = "file-inspector";
/// The narrowest column the composer and its footer read well in.
const MIN_COMPOSER_COLUMN: f32 = 460.0;

/// The side panel's default and widest. It stretches by dragging its left
/// edge, up to half the window; widths stay on whole points so hairlines do
/// not blur.
fn side_panel_widths(ui: &Ui) -> (f32, f32) {
    let screen = ui.ctx().content_rect().width();
    let max = (screen * 0.5).round().max(280.0);
    let default = (screen * 0.42).round().clamp(280.0, max.min(560.0));
    (default, max)
}

impl Shell {
    pub(super) fn composer_fits_beside_side_panel(&self, ui: &Ui) -> bool {
        // Last frame's width, which follows a drag of the panel's edge.
        let panel = PanelState::load(ui.ctx(), ui.scope_id().with_salt(IdSalt::new(SIDE_PANEL)))
            .map_or_else(|| side_panel_widths(ui).0, |state| state.outer_rect.width());
        ui.available_width() - panel >= MIN_COMPOSER_COLUMN
    }

    /// The thread's terminal or changed files, whichever is on screen.
    pub(super) fn side_panel(
        &mut self,
        ui: &mut Ui,
        thread_id: &ThreadId,
        summary: Option<&Thread>,
    ) {
        if self.terminal_visible(thread_id) {
            let (default, max) = side_panel_widths(ui);
            Panel::right(SIDE_PANEL)
                .resizable(true)
                .default_size(default)
                .size_range(280.0..=max)
                .frame(Frame::new().fill(theme::bg()))
                .show(ui, |ui| {
                    let connected = self.model.connection == ConnectionState::Connected;
                    let Some(terminal) = self.view.terminals.get_mut(thread_id) else {
                        return;
                    };
                    let actions = terminal.show(ui, connected);
                    self.terminal_actions(thread_id, actions);
                });
        }

        let root = self.thread_root(summary);
        if self.view.inspector.is_open(thread_id) {
            let (default, max) = side_panel_widths(ui);
            Panel::right(SIDE_PANEL)
                .resizable(true)
                .default_size(default)
                .size_range(280.0..=max)
                .frame(Frame::new().fill(theme::bg()))
                .show(ui, |ui| {
                    let connected = self.model.connection == ConnectionState::Connected;
                    self.view.inspector.show(
                        ui,
                        self.model.thread.as_ref(),
                        root.as_deref().map(std::path::Path::new),
                        connected,
                        &mut self.outbox,
                    );
                });
        }
    }
}
