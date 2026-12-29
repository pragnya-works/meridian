mod dialogs;
mod draft_heading;
mod draft_page;
mod forking;
mod header;
mod launcher;
mod projects;
mod rewinding;
mod side_panel;
#[cfg(test)]
mod tests;
mod thread_page;
mod updates;
mod view_state;

use crate::appearance::{Appearance, Mode};
use crate::attachments::ImageJobs;
use crate::chrome::{self, SidebarSlide};
use crate::client::ClientCommand;
use crate::model::{AppModel, ConnectionState, ThreadStatus};
use crate::preview::PreviewJobs;
use crate::terminal::{Terminal, TerminalAction};
use crate::update::Updates;
use crate::{deletion, file_inspector, sidebar, theme, widgets};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, Utc};
use egui::{CentralPanel, Frame, Key, Modifiers, Ui};
use meridian_core::domain::{RunStatus, Thread};
use meridian_core::ids::ThreadId;
pub use meridian_core::title::derive_title;
use meridian_server::terminal::{
    TerminalCloseInput, TerminalInput, TerminalOpenInput, TerminalResizeInput,
};
use std::time::Duration;
pub use view_state::{FilePicker, FolderPicker, ViewState};

const HEADER_HEIGHT: f32 = 52.0;
const BRANCH_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

pub struct Shell {
    pub model: AppModel,
    view: ViewState,
    outbox: Vec<ClientCommand>,
    styled: bool,
    top_inset: f32,
    clock: Option<DateTime<Utc>>,
    motion: theme::Motion,
    pick_folder: FolderPicker,
    pick_files: FilePicker,
    image_jobs: ImageJobs,
    preview_jobs: PreviewJobs,
    appearance: Appearance,
    updates: Updates,
    appearance_changed: bool,
    window_mode: Option<Mode>,
    sidebar_slide: SidebarSlide,
}

impl Default for Shell {
    fn default() -> Self {
        Self {
            model: AppModel::default(),
            view: ViewState::default(),
            outbox: vec![],
            styled: false,
            top_inset: 0.0,
            clock: None,
            motion: theme::Motion::default(),
            pick_folder: Box::new(|| None),
            pick_files: Box::new(Vec::new),
            image_jobs: ImageJobs::default(),
            preview_jobs: PreviewJobs::default(),
            appearance: Appearance::default(),
            updates: Updates::new(None),
            appearance_changed: false,
            window_mode: None,
            sidebar_slide: SidebarSlide::default(),
        }
    }
}

impl Shell {
    pub fn with_top_inset(mut self, inset: f32) -> Self {
        self.top_inset = inset;
        self
    }

    pub fn with_folder_picker(mut self, picker: FolderPicker) -> Self {
        self.pick_folder = picker;
        self
    }

    pub fn with_file_picker(mut self, picker: FilePicker) -> Self {
        self.pick_files = picker;
        self
    }

    pub fn with_attachment_server(mut self, url: &str, token: String) -> Self {
        self.preview_jobs = PreviewJobs::with_host(url, token);
        self
    }

    pub(crate) fn with_updates(mut self, updates: Updates) -> Self {
        self.updates = updates;
        self
    }

    pub fn with_appearance(mut self, appearance: Appearance) -> Self {
        self.appearance = appearance;
        self
    }

    pub fn appearance(&self) -> &Appearance {
        &self.appearance
    }

    pub fn take_appearance(&mut self) -> Option<Appearance> {
        std::mem::take(&mut self.appearance_changed).then(|| self.appearance.clone())
    }

    pub fn with_clock(mut self, now: DateTime<Utc>) -> Self {
        self.clock = Some(now);
        self
    }

    pub fn with_motion(mut self, motion: theme::Motion) -> Self {
        self.motion = motion;
        self
    }

    pub fn with_local_apps(mut self, on: bool) -> Self {
        self.view.inspector.local_apps = on;
        self
    }

    fn accepts_file_drop(&self) -> bool {
        self.accepts_project_drop() && !self.view.adds.is_open()
    }

    pub fn take_commands(&mut self) -> Vec<ClientCommand> {
        std::mem::take(&mut self.outbox)
    }

    pub fn apply_update(&mut self, state: meridian_update::state::UpdateState) {
        self.updates.apply(state);
    }

    pub fn take_update_commands(&mut self) -> Vec<meridian_update::state::UpdaterCommand> {
        self.updates.take_commands()
    }

    pub fn restart_for_update(&self) -> bool {
        self.updates.restart_for_update()
    }

    pub fn composer_text(&self) -> Option<&str> {
        self.view
            .composers
            .get(&self.composer_key()?)
            .map(|draft| draft.text.as_str())
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let areas = widgets::AreaSizes::capture(ui.ctx());
        self.draw(ui);
        areas.settle(ui.ctx());
    }

    fn draw(&mut self, ui: &mut Ui) {
        let context = ui.ctx().clone();
        if !self.styled {
            theme::install(&context);
            self.apply_theme(ui);
            egui_extras::install_image_loaders(&context);
            self.styled = true;
            context.request_discard("fonts become active on the next pass");
            return;
        }
        self.apply_theme(ui);
        let now = self.clock.unwrap_or_else(Utc::now);
        self.return_keyboard(&context);
        self.give_up_on_a_lost_fork(&context);
        self.hand_back_rewound_message(&context);
        let presses = self.palette_keys(&context);
        if self.view.preview.is_none()
            && context.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::N))
        {
            self.start_draft(self.model.selected_project.clone());
        }
        if context.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Comma)) {
            self.open_settings();
        }
        self.project_input(&context);

        let open = !self.appearance.sidebar_collapsed;
        let openness = self.sidebar_slide.openness(&context, self.top_inset, open);
        let action = chrome::sidebar_panel(ui, openness, |ui| {
            sidebar::show(
                ui,
                &mut self.model,
                &mut self.view,
                &mut self.outbox,
                now,
                self.top_inset,
            )
        })
        .flatten();
        if let Some(action) = action {
            self.handle_sidebar(action);
        }

        CentralPanel::default()
            .frame(Frame::new().fill(theme::bg()))
            .show(ui, |ui| self.main(ui, now));
        if self
            .sidebar_slide
            .toggle(&context, self.top_inset, open, self.motion)
        {
            self.appearance.sidebar_collapsed = open;
            self.appearance_changed = true;
        }
        let connected = self.model.connection == ConnectionState::Connected;
        self.custom_model_dialog(&context, connected);
        if let Some(settings) = self.view.settings.as_mut() {
            let mode = self.appearance.effective_mode(context.system_theme());
            let outcome = settings.show(
                &context,
                &mut self.appearance,
                mode,
                connected,
                &mut self.updates,
            );
            self.outbox.extend(outcome.commands);
            self.appearance_changed |= outcome.changed;
            if outcome.close {
                self.view.settings = None;
            }
            if outcome.changed || outcome.close {
                context.request_repaint();
            }
        }
        if self
            .view
            .preview
            .as_mut()
            .is_some_and(|preview| preview.show(&context, &self.preview_jobs))
        {
            self.view.preview = None;
            context.request_repaint();
        }
        self.delete_dialog(&context);
        if let Some(dialog) = &mut self.view.delete_project
            && !deletion::confirm_project(&context, dialog, &self.model, &mut self.outbox)
        {
            self.view.delete_project = None;
        }
        let connected = self.model.connection == ConnectionState::Connected;
        let before_review = self.outbox.len();
        if let Some(dialog) = &mut self.view.revert
            && !dialog.show(
                &context,
                self.model.thread.as_ref(),
                connected,
                &mut self.outbox,
            )
        {
            self.view.revert = None;
        }
        if let Some(ClientCommand::RewindThread(input)) = self.outbox.get(before_review) {
            self.view.rewinding.insert(
                input.thread_id.clone(),
                rewinding::Rewinding::requested(input),
            );
        }
        self.show_palette(&context, &presses);
        self.toasts(&context);
        if let Some(pick) = self.view.adds.show(&context, &self.model, &mut self.outbox) {
            self.pick_project(pick);
        }

        let mut file_link = None;
        context.output_mut(|output| {
            output.commands.retain(|command| {
                if let egui::OutputCommand::OpenUrl(open) = command
                    && let Some(selection) = file_inspector::file_link(&open.url)
                    && file_link.is_none()
                {
                    file_link = Some(selection);
                    return false;
                }
                true
            });
        });
        if let Some(selection) = file_link
            && let Some(thread_id) = self.model.selected_thread.clone()
        {
            let root = self.thread_summary(&thread_id).and_then(|thread| {
                thread.worktree_path.clone().or_else(|| {
                    self.model
                        .project(&thread.project_id)
                        .map(|project| project.workspace_root.clone())
                })
            });
            self.view.inspector.open(
                &thread_id,
                root.as_deref().map(std::path::Path::new),
                selection,
            );
            context.request_repaint();
        }
        self.view
            .inspector
            .follow_thread(self.model.selected_thread.as_ref());
        self.view
            .agents
            .follow_thread(self.model.selected_thread.as_ref());

        let animating = self.model.thread.as_ref().is_some_and(|state| {
            state.active_run().is_some_and(|run| {
                run.status != RunStatus::Queued
                    || !state
                        .thread
                        .as_ref()
                        .is_some_and(|thread| thread.queue_paused)
            })
        }) || self.model.threads.iter().any(|thread| {
            !thread.queue_paused && self.model.thread_status(&thread.id) != ThreadStatus::Idle
        });
        if animating {
            context.request_repaint_after(Duration::from_millis(66));
        }
    }

    fn main(&mut self, ui: &mut Ui, now: DateTime<Utc>) {
        let toggle = self.sidebar_slide.rect(self.top_inset);
        let lead = chrome::toggle_lead(toggle, ui.max_rect(), chrome::BANNER_PAD);
        if self.model.connection == ConnectionState::Disconnected {
            chrome::banner(ui, lead);
        }
        self.updates.show_banner(ui, lead);
        if let Some(thread_id) = self.model.selected_thread.clone() {
            self.thread_view(ui, thread_id, now);
        } else if self.model.projects.is_empty() {
            if self.model.connection == ConnectionState::Connected {
                self.welcome(ui);
            } else {
                ui.centered_and_justified(|ui| {
                    widgets::spinner(ui, 18.0, theme::text_faint());
                });
            }
        } else {
            self.draft_view(ui);
        }
    }

    fn thread_summary(&self, thread_id: &ThreadId) -> Option<Thread> {
        self.model
            .threads
            .iter()
            .find(|thread| &thread.id == thread_id)
            .cloned()
            .or_else(|| {
                self.model
                    .thread
                    .as_ref()
                    .and_then(|state| state.thread.clone())
            })
    }

    fn thread_view(&mut self, ui: &mut Ui, thread_id: ThreadId, now: DateTime<Utc>) {
        let summary = self.thread_summary(&thread_id);
        ui.push_id(&thread_id, |ui| {
            self.thread_panels(ui, &thread_id, summary.as_ref(), now)
        });
    }

    fn open_terminal(&mut self, thread_id: &ThreadId) {
        self.view
            .terminals
            .insert(thread_id.clone(), Terminal::new());
        self.view.inspector.close();
        self.view.agents.close();
        self.outbox
            .push(ClientCommand::OpenTerminal(TerminalOpenInput {
                thread_id: thread_id.clone(),
                rows: 24,
                cols: 80,
            }));
    }

    fn close_terminal(&mut self, thread_id: &ThreadId) {
        if self.view.terminals.remove(thread_id).is_some() {
            self.outbox
                .push(ClientCommand::CloseTerminal(TerminalCloseInput {
                    thread_id: thread_id.clone(),
                }));
        }
    }

    fn terminal_visible(&self, thread_id: &ThreadId) -> bool {
        self.view.terminals.contains_key(thread_id)
            && !self.view.inspector.is_open(thread_id)
            && !self.view.agents.is_open(thread_id)
    }

    fn toggle_terminal(&mut self, thread_id: &ThreadId) {
        if self.terminal_visible(thread_id) {
            self.close_terminal(thread_id);
        } else if self.view.terminals.contains_key(thread_id) {
            self.view.inspector.close();
            self.view.agents.close();
        } else {
            self.open_terminal(thread_id);
        }
    }

    fn terminal_actions(&mut self, thread_id: &ThreadId, actions: Vec<TerminalAction>) {
        for action in actions {
            match action {
                TerminalAction::Input(bytes) => {
                    self.outbox
                        .push(ClientCommand::TerminalInput(TerminalInput {
                            thread_id: thread_id.clone(),
                            data: BASE64.encode(bytes),
                        }));
                }
                TerminalAction::Resize { rows, cols } => {
                    self.outbox
                        .push(ClientCommand::ResizeTerminal(TerminalResizeInput {
                            thread_id: thread_id.clone(),
                            rows,
                            cols,
                        }));
                }
                TerminalAction::Close => {
                    self.close_terminal(thread_id);
                }
            }
        }
    }

    fn thread_root(&self, summary: Option<&Thread>) -> Option<String> {
        summary.and_then(|thread| {
            thread.worktree_path.clone().or_else(|| {
                self.model
                    .project(&thread.project_id)
                    .map(|project| project.workspace_root.clone())
            })
        })
    }
}

fn column<R>(ui: &mut Ui, max_width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let available = ui.available_width();
    let width = (available - 48.0).clamp(0.0, max_width);
    let margin = ((available - width) / 2.0).max(0.0);
    ui.horizontal(|ui| {
        ui.add_space(margin);
        ui.vertical(|ui| {
            ui.set_width(width);
            add(ui)
        })
        .inner
    })
    .inner
}
