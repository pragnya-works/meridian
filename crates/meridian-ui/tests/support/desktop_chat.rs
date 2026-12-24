//! The window on a real server, for a test that also types, clicks and reads
//! what the agent replied.

#[path = "desktop.rs"]
mod window;

use egui_kittest::kittest::Queryable;
use meridian_core::domain::{MessageRole, ThreadState};
use std::time::Duration;
pub use window::Desktop;

/// The text of the agent's last reply.
pub fn final_reply(state: &ThreadState) -> Option<&str> {
    state
        .messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::Assistant)
        .map(|message| message.text.as_str())
}

impl Desktop {
    pub fn type_message(&mut self, text: &str) {
        let editor = self
            .window
            .get_by_role(egui::accesskit::Role::MultilineTextInput);
        editor.click();
        editor.type_text(text);
        self.draw();
    }

    pub fn click(&mut self, label: &str) {
        self.window
            .get_by_role_and_label(egui::accesskit::Role::Button, label)
            .click();
        self.draw();
    }

    /// Clicks a button and draws only the frame that handles the click.
    pub fn click_once(&mut self, label: &str) {
        self.window
            .get_by_role_and_label(egui::accesskit::Role::Button, label)
            .click();
        self.frame();
    }

    /// Draws exactly one display frame and sends what it asked for.
    pub fn frame(&mut self) {
        self.window.step();
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    /// The next update from the server, within a bounded deadline.
    pub fn next_update(&mut self, reason: &str) -> meridian_ui::client::ClientUpdate {
        self.client
            .updates
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("timed out waiting for {reason}"))
    }

    pub fn wait_for_text(&mut self, text: &str) {
        self.wait(text, |model| {
            model.thread.as_ref().and_then(final_reply) == Some(text)
        });
        self.window.get_by_label_contains(text);
    }
}
