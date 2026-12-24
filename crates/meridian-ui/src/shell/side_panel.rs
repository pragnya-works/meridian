//! The thread view's right side panel, its terminal, changed files or
//! sub-agents, and where it goes relative to the composer.

use super::Shell;
use crate::model::ConnectionState;
use crate::theme;
use crate::timeline::{self, TimelineContext};
use crate::widgets::{self, Icon};
use chrono::{DateTime, Utc};
use egui::{Frame, IdSalt, Panel, PanelState, Ui, vec2};
use meridian_core::domain::Thread;
use meridian_core::ids::{ThreadId, TurnItemId};
use std::path::Path;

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

    /// The thread's changed files, sub-agents or terminal, whichever is on
    /// screen.
    pub(super) fn side_panel(
        &mut self,
        ui: &mut Ui,
        thread_id: &ThreadId,
        summary: Option<&Thread>,
        now: DateTime<Utc>,
    ) {
        let files = self.view.inspector.is_open(thread_id);
        let agents = self.agents_visible(thread_id);
        if !files && !agents && !self.terminal_visible(thread_id) {
            return;
        }
        let (default, max) = side_panel_widths(ui);
        Panel::right(SIDE_PANEL)
            .resizable(true)
            .default_size(default)
            .size_range(280.0..=max)
            .frame(Frame::new().fill(theme::bg()))
            .show(ui, |ui| {
                let connected = self.model.connection == ConnectionState::Connected;
                if files {
                    let root = self.thread_root(summary);
                    self.view.inspector.show(
                        ui,
                        self.model.thread.as_ref(),
                        root.as_deref().map(Path::new),
                        connected,
                        &mut self.outbox,
                    );
                } else if agents {
                    self.agents_panel(ui, thread_id, summary, now);
                } else if let Some(terminal) = self.view.terminals.get_mut(thread_id) {
                    let actions = terminal.show(ui, connected);
                    self.terminal_actions(thread_id, actions);
                }
            });
    }

    /// Whether the thread's sub-agents are the panel on screen. A file opened
    /// from them covers them, and closing it leads back.
    fn agents_visible(&self, thread_id: &ThreadId) -> bool {
        self.view.agents.is_open(thread_id) && !self.view.inspector.is_open(thread_id)
    }

    /// Opens the panel on one sub-agent, or on the list of all.
    pub(super) fn show_agents(&mut self, thread_id: &ThreadId, agent: Option<TurnItemId>) {
        self.view.inspector.close();
        self.view.agents = AgentsPanel {
            thread: Some(thread_id.clone()),
            agent,
        };
    }

    /// The header's way to the panel, in threads that have sub-agents.
    pub(super) fn agents_button(&mut self, ui: &mut Ui, thread_id: &ThreadId) {
        let at_work = self
            .model
            .thread
            .as_ref()
            .and_then(timeline::agents_at_work);
        let Some(at_work) = at_work else {
            return;
        };
        let visible = self.agents_visible(thread_id);
        let label = match at_work {
            0 => "Agents".to_owned(),
            count => format!("Agents, {count} active"),
        };
        let button =
            widgets::icon_button_with(ui, Icon::Agents, 28.0, visible, &label, Some(&label));
        if at_work > 0 {
            let dot = button.rect.right_top() + vec2(-6.0, 6.0);
            ui.painter().circle_filled(dot, 4.5, theme::bg());
            ui.painter().circle_filled(dot, 3.0, theme::accent());
        }
        if button.clicked() {
            if visible {
                self.view.agents.close();
            } else {
                self.show_agents(thread_id, None);
            }
            ui.ctx().request_repaint();
        }
    }

    fn agents_panel(
        &mut self,
        ui: &mut Ui,
        thread_id: &ThreadId,
        summary: Option<&Thread>,
        now: DateTime<Utc>,
    ) {
        let root = self.thread_root(summary);
        let Some(state) = self.model.thread.as_ref() else {
            return;
        };
        let before = self.view.agents.agent.clone();
        let mut file_selection = None;
        let mut cx = TimelineContext {
            toggled: &mut self.view.toggled,
            markdown: &mut self.view.markdown,
            commands: &mut self.outbox,
            preview: &mut self.view.preview,
            preview_jobs: &self.preview_jobs,
            file_selection: &mut file_selection,
            agent: &mut self.view.agents.agent,
            control: self.model.agent_control(state, &mut self.view.agent_drafts),
            revert: &mut self.view.revert,
            jump_to: None,
            now,
            motion: self.motion,
        };
        let close = timeline::show_agents(ui, state, &mut cx);
        if close {
            self.view.agents.close();
        }
        if let Some(selection) = file_selection {
            let root = root.as_deref().map(Path::new);
            self.view.inspector.open(thread_id, root, selection);
            ui.ctx().request_repaint();
        }
        if self.view.agents.agent != before {
            ui.ctx().request_repaint();
        }
    }
}

/// Which thread's sub-agents are open beside the chat, and which one of them.
#[derive(Default)]
pub(super) struct AgentsPanel {
    thread: Option<ThreadId>,
    agent: Option<TurnItemId>,
}

impl AgentsPanel {
    pub(super) fn is_open(&self, thread: &ThreadId) -> bool {
        self.thread.as_ref() == Some(thread)
    }

    /// The sub-agent that is open, unless the panel lists all.
    pub(super) fn shown(&self, thread: &ThreadId) -> Option<TurnItemId> {
        self.agent.clone().filter(|_| self.is_open(thread))
    }

    pub(super) fn close(&mut self) {
        *self = Self::default();
    }

    pub(super) fn follow_thread(&mut self, thread: Option<&ThreadId>) {
        if self.thread.as_ref() != thread {
            self.close();
        }
    }
}
