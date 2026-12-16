//! Inline editing of follow-ups that are still waiting in a thread's queue.
//!
//! The server accepts an edit only while the run is queued. If the run
//! leaves the queue first, the unsaved text is handed back so the shell can
//! put it in the composer instead of dropping it.

use crate::client::{ClientCommand, ClientUpdate};
use crate::emoji::cluster::{self, Editable};
use crate::theme;
use crate::widgets::{self, ButtonKind};
use egui::text::{CCursor, CCursorRange};
use egui::{Align, Frame, Key, KeyboardShortcut, Layout, Margin, Modifiers, RichText, Stroke, Ui};
use meridian_core::domain::{Message, Run, RunStatus, ThreadState};
use meridian_core::ids::{RunId, ThreadId};

pub(crate) const EDITOR_ID: &str = "queued-message-editor";

struct Edit {
    thread_id: ThreadId,
    run_id: RunId,
    text: String,
    /// The queued text this edit started from, to tell whether it is dirty.
    original: String,
    has_attachments: bool,
    saving: bool,
    /// The server accepted the edit; close once the new text arrives.
    saved: bool,
    error: Option<String>,
    focus: bool,
}

impl Edit {
    fn dirty(&self) -> bool {
        self.text.trim() != self.original.trim()
    }

    fn can_save(&self) -> bool {
        !self.saving && (!self.text.trim().is_empty() || self.has_attachments)
    }
}

/// Edited text that never reached its run, because the run left the queue.
pub(crate) struct Unsaved {
    pub thread_id: ThreadId,
    pub text: String,
}

#[derive(Default)]
pub(crate) struct QueueEditor(Option<Edit>);

impl QueueEditor {
    pub fn is_editing(&self, run_id: &RunId) -> bool {
        self.0.as_ref().is_some_and(|edit| &edit.run_id == run_id)
    }

    pub fn is_open_in(&self, thread_id: &ThreadId) -> bool {
        self.0
            .as_ref()
            .is_some_and(|edit| &edit.thread_id == thread_id)
    }

    pub fn open(&mut self, run: &Run, message: &Message) {
        self.0 = Some(Edit {
            thread_id: run.thread_id.clone(),
            run_id: run.id.clone(),
            text: message.text.clone(),
            original: message.text.clone(),
            has_attachments: !message.attachments.is_empty(),
            saving: false,
            saved: false,
            error: None,
            focus: true,
        });
    }

    pub fn observe(&mut self, update: &ClientUpdate) {
        let Some(edit) = &mut self.0 else { return };
        match update {
            ClientUpdate::QueuedRunEdited { run_id, result } if *run_id == edit.run_id => {
                edit.saving = false;
                match result {
                    Ok(()) => edit.saved = true,
                    Err(error) => {
                        edit.error = Some(save_error(error));
                        edit.focus = true;
                    }
                }
            }
            ClientUpdate::Disconnected if std::mem::take(&mut edit.saving) => {
                edit.error = Some(
                    "Connection lost before the edit was confirmed. Save again after Meridian reconnects."
                        .into(),
                );
                edit.focus = true;
            }
            _ => {}
        }
    }

    /// Follows the thread as it changes. Closes the editor once a saved edit
    /// is visible or the run leaves the queue, and returns any edited text
    /// that did not make it into the run.
    pub fn reconcile(&mut self, state: &ThreadState) -> Option<Unsaved> {
        let edit = self.0.as_mut()?;
        if state.thread.as_ref().map(|thread| &thread.id) != Some(&edit.thread_id) {
            return None;
        }
        let run = state.runs.iter().find(|run| run.id == edit.run_id);
        let message = run
            .and_then(|run| run.trigger_message_id.as_ref())
            .and_then(|id| state.messages.iter().find(|message| message.id == *id));
        let queued = run.is_some_and(|run| run.status == RunStatus::Queued);
        let Some(message) = message.filter(|_| queued) else {
            // A save in flight still gets an answer; decide then.
            if edit.saving {
                return None;
            }
            let edit = self.0.take()?;
            return (edit.dirty() && !edit.saved).then_some(Unsaved {
                thread_id: edit.thread_id,
                text: edit.text.trim().to_owned(),
            });
        };
        if edit.saved {
            if message.text.trim() == edit.text.trim() {
                self.0 = None;
            }
            return None;
        }
        if message.text != edit.original {
            // Someone else changed it, for example through MCP. Follow the
            // new text unless the user has already started typing.
            if !edit.dirty() {
                edit.text = message.text.clone();
            }
            edit.original = message.text.clone();
        }
        None
    }

    /// Draws the editor in place of the queued row it belongs to.
    pub fn show(&mut self, ui: &mut Ui, connected: bool, commands: &mut Vec<ClientCommand>) {
        let Some(edit) = &mut self.0 else { return };
        let id = ui.make_persistent_id(EDITOR_ID);
        let focused = ui.memory(|memory| memory.has_focus(id));
        let mut save = false;
        let mut cancel = false;
        if focused && connected && edit.can_save() {
            save = ui.input_mut(widgets::consume_plain_enter);
        }
        Frame::new()
            .fill(theme::code())
            .stroke(Stroke::new(1.0, theme::border_strong()))
            .corner_radius(theme::RADIUS)
            .inner_margin(Margin::symmetric(8, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt("queued-message-editor-scroll")
                    .max_height(132.0)
                    .show(ui, |ui| {
                        let mut buffer = Editable(&mut edit.text);
                        let field = egui::TextEdit::multiline(&mut buffer)
                            .id(id)
                            .frame(Frame::NONE.inner_margin(Margin::symmetric(4, 2)))
                            .font(theme::body(13.0))
                            .text_color(theme::text_strong())
                            .hint_text(
                                RichText::new("Edit the queued message").color(theme::text_faint()),
                            )
                            .desired_rows(1)
                            .desired_width(f32::INFINITY)
                            .interactive(!edit.saving)
                            .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
                        let mut output = cluster::show(ui, field);
                        let response = &output.response.response;
                        if std::mem::take(&mut edit.focus) {
                            response.request_focus();
                            let end = CCursor::new(edit.text.chars().count());
                            output
                                .state
                                .cursor
                                .set_char_range(Some(CCursorRange::one(end)));
                            output.state.store(ui.ctx(), id);
                        }
                        if output.response.response.changed() {
                            edit.error = None;
                        }
                        // egui drops text focus on Escape before widgets see the key.
                        cancel = response.lost_focus()
                            && !edit.saving
                            && ui.input(|input| input.key_pressed(Key::Escape));
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let (status, color) = if let Some(error) = &edit.error {
                        (error.as_str(), theme::danger())
                    } else if edit.saving {
                        ("Saving…", theme::text_muted())
                    } else if !connected {
                        ("Reconnect to save this edit.", theme::text_muted())
                    } else if edit.text.trim().is_empty() && !edit.has_attachments {
                        (
                            "A queued message needs text. Cancel it instead to drop it.",
                            theme::text_muted(),
                        )
                    } else if edit.has_attachments {
                        ("Attachments stay as they were sent.", theme::text_faint())
                    } else {
                        ("Enter to save · Esc to cancel", theme::text_faint())
                    };
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let save_button = ui
                            .add_enabled_ui(connected && edit.can_save(), |ui| {
                                widgets::button(ui, ButtonKind::Primary, None, "Save")
                            })
                            .inner;
                        save |= save_button.clicked();
                        cancel |= ui
                            .add_enabled_ui(!edit.saving, |ui| {
                                widgets::button(ui, ButtonKind::Ghost, None, "Cancel edit")
                            })
                            .inner
                            .clicked();
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(status).font(theme::body(12.0)).color(color),
                                )
                                .wrap(),
                            );
                        });
                    });
                });
            });
        if cancel {
            self.0 = None;
            return;
        }
        if save {
            if !edit.dirty() {
                self.0 = None;
                return;
            }
            edit.saving = true;
            edit.error = None;
            commands.push(ClientCommand::EditQueuedRun {
                thread_id: edit.thread_id.clone(),
                run_id: edit.run_id.clone(),
                text: edit.text.trim().to_owned(),
            });
        }
    }
}

/// Turns the server's rejection into a sentence about this message.
fn save_error(error: &str) -> String {
    match error {
        "run has already started" | "this follow-up is being delivered to the provider" => {
            "This message was sent before the edit was saved.".into()
        }
        "run is already terminal" => "This message is no longer queued.".into(),
        "message text is empty" => "A queued message needs text.".into(),
        other => format!("Couldn’t save the edit: {other}"),
    }
}
