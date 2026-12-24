//! Opening the command palette and doing what is picked in it.

use super::Shell;
use crate::model::ConnectionState;
use crate::palette::{self, Outcome, Palette, Press, Target};
use crate::sidebar::SidebarAction;
use crate::terminal;
use egui::{Context, Key, KeyboardShortcut, Modifiers};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};

const SHORTCUT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::K);

/// What gets the keyboard after the palette.
#[derive(Clone, Copy)]
pub(super) enum Refocus {
    Composer,
    Widget(egui::Id),
}

impl Shell {
    /// Opens or closes the palette for its shortcut, and takes the keys it
    /// reads before anything under it can.
    pub(super) fn palette_keys(&mut self, context: &Context) -> Vec<Press> {
        // Off macOS the shortcut is the terminal's to delete a line with.
        let terminals_key = !context.os().is_mac() && terminal::has_keyboard(context);
        let toggled =
            !terminals_key && context.input_mut(|input| input.consume_shortcut(&SHORTCUT));
        if self.view.palette.is_some() {
            let mut presses = palette::take_keys(context);
            if toggled {
                presses.insert(0, Press::Close);
            }
            return presses;
        }
        if toggled {
            self.open_palette(context.memory(|memory| memory.focused()));
        }
        Vec::new()
    }

    /// `focused` gets the keyboard back if nothing is picked.
    pub(super) fn open_palette(&mut self, focused: Option<egui::Id>) {
        // Another dialog keeps the window until it is answered.
        if !self.accepts_project_drop() || self.view.revert.is_some() {
            return;
        }
        self.view.adds.close();
        self.view.refocus = None;
        self.view.palette = Some(Palette::new(focused));
    }

    /// Gives the keyboard on once no dialog covers the window: egui refuses
    /// it to what is under one for a pass after the dialog is gone.
    pub(super) fn return_keyboard(&mut self, context: &Context) {
        let Some(refocus) = self.view.refocus else {
            return;
        };
        if context.memory(|memory| memory.top_modal_layer()).is_some() {
            context.request_repaint();
            return;
        }
        self.view.refocus = None;
        match refocus {
            Refocus::Composer => self.view.focus_composer = true,
            Refocus::Widget(id) => context.memory_mut(|memory| memory.request_focus(id)),
        }
        context.request_repaint();
    }

    pub(super) fn show_palette(&mut self, context: &Context, presses: &[Press]) {
        let Some(palette) = &mut self.view.palette else {
            return;
        };
        let outcome = palette.show(context, &self.model, presses);
        let connected = self.model.connection == ConnectionState::Connected;
        self.outbox.extend(palette.request(connected));
        let Some(outcome) = outcome else { return };
        let returns_to = palette.returns_focus_to;
        self.view.palette = None;
        match outcome {
            Outcome::Close => self.view.refocus = returns_to.map(Refocus::Widget),
            Outcome::Run(target) => self.run(target),
        }
        context.request_repaint();
    }

    fn run(&mut self, target: Target) {
        match target {
            Target::NewThread => self.draft_in(self.model.selected_project.clone()),
            Target::OpenFolder => self.browse_for_project(),
            Target::CustomModels => self.handle_sidebar(SidebarAction::CustomModels),
            Target::Settings => self.open_settings(),
            Target::ToggleSidebar => {
                self.appearance.sidebar_collapsed = !self.appearance.sidebar_collapsed;
                self.appearance_changed = true;
            }
            Target::Project(id) => self.draft_in(Some(id)),
            Target::Thread(id) => self.open_thread(id, None),
            Target::Message(thread, message) => self.open_thread(thread, Some(message)),
        }
    }

    fn draft_in(&mut self, project: Option<ProjectId>) {
        self.start_draft(project);
        self.view.refocus = Some(Refocus::Composer);
    }

    /// Selects a thread, at `message` if one is named.
    fn open_thread(&mut self, thread_id: ThreadId, message: Option<MessageId>) {
        let project = self
            .model
            .threads
            .iter()
            .find(|thread| thread.id == thread_id)
            .map(|thread| thread.project_id.clone());
        if let Some(project) = project {
            self.view.collapsed_projects.remove(&project);
        }
        self.outbox.extend(self.model.select_thread(thread_id));
        self.view.jump_to = message;
        self.view.refocus = Some(Refocus::Composer);
    }
}
