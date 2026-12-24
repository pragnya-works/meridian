//! A window on a real server: what the client sends and hears moves only when
//! the test draws, so that every state it checks is one a user sees.

use egui_kittest::kittest::Queryable;
use meridian_core::ids::ThreadId;
use meridian_ui::client::UiClient;
use meridian_ui::model::AppModel;
use meridian_ui::shell::Shell;
use std::time::{Duration, Instant};

pub struct Desktop {
    pub window: egui_kittest::Harness<'static, Shell>,
    pub client: UiClient,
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
}
