//! A window on a real server: what the client sends and hears moves only when
//! the test draws, so that every state it checks is one a user sees.

use egui_kittest::kittest::Queryable;
use meridian_core::domain::{MessageRole, ThreadState};
use meridian_core::ids::ThreadId;
use meridian_ui::client::UiClient;
use meridian_ui::model::AppModel;
use meridian_ui::shell::Shell;
use std::time::{Duration, Instant};

pub struct Desktop {
    pub window: egui_kittest::Harness<'static, Shell>,
    pub client: UiClient,
}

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
    pub fn draw(&mut self) {
        self.window.run_steps(3);
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    pub fn wait(&mut self, reason: &str, until: impl Fn(&AppModel) -> bool) {
        self.wait_until(reason, |desktop| until(&desktop.window.state().model));
    }

    /// Applies client updates until the drawn window satisfies `until`.
    pub fn wait_until(&mut self, reason: &str, until: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !until(self) {
            let update = self
                .client
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for {reason}; errors: {:?}; statuses: {:?}",
                        self.window.state().model.errors,
                        self.window.state().model.thread.as_ref().map(|state| state
                            .runs
                            .iter()
                            .map(|run| run.status)
                            .collect::<Vec<_>>())
                    )
                });
            self.window.state_mut().apply(update);
            self.draw();
        }
    }

    pub fn open(&mut self, title: &str, thread: &ThreadId) {
        self.window
            .get_by_role_and_label(egui::accesskit::Role::Button, title)
            .click();
        self.draw();
        self.wait(title, |model| {
            model
                .thread
                .as_ref()
                .and_then(|state| state.thread.as_ref())
                .is_some_and(|loaded| &loaded.id == thread)
        });
    }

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
