//! Confirmations for permanently deleting a thread, or a project with all
//! of its threads.

use crate::client::{ClientCommand, ClientUpdate};
use crate::model::{AppModel, ConnectionState, ThreadStatus};
use crate::sidebar::managed_branch;
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{Align, Context, Layout, RichText, Ui};
use meridian_core::domain::Thread;
use meridian_core::ids::ProjectId;

/// A project waiting for, or in the middle of, deletion.
pub(crate) struct ProjectDelete {
    project_id: ProjectId,
    /// Sent and not answered yet. The dialog cannot be dismissed meanwhile.
    pending: bool,
    error: Option<String>,
}

impl ProjectDelete {
    pub(crate) fn new(project_id: ProjectId) -> Self {
        Self {
            project_id,
            pending: false,
            error: None,
        }
    }

    /// Folds the server's answer into the dialog. Returns true when the
    /// update is fully handled here and should not also become a toast.
    pub(crate) fn apply(&mut self, update: &ClientUpdate) -> bool {
        match update {
            ClientUpdate::ProjectDeletionFailed {
                project_id,
                message,
            } if *project_id == self.project_id => {
                self.pending = false;
                self.error = Some(format!("Couldn’t delete the project: {message}"));
                true
            }
            ClientUpdate::Disconnected if self.pending => {
                self.pending = false;
                self.error = Some(
                    "Connection lost before the deletion was confirmed. Meridian shows the \
                     project again if it still exists."
                        .into(),
                );
                false
            }
            _ => false,
        }
    }
}

/// Draws the dialog. Returns false once it should close: after a cancel, or
/// when the project is gone, whether deleted here or elsewhere.
pub(crate) fn confirm_project(
    context: &Context,
    dialog: &mut ProjectDelete,
    model: &AppModel,
    outbox: &mut Vec<ClientCommand>,
) -> bool {
    let Some(project) = model.project(&dialog.project_id) else {
        return false;
    };
    let threads = model
        .threads
        .iter()
        .filter(|thread| thread.project_id == project.id)
        .collect::<Vec<_>>();
    let archived = threads
        .iter()
        .filter(|thread| thread.archived_at.is_some())
        .count();
    let branches = threads
        .iter()
        .filter_map(|thread| managed_branch(thread))
        .collect::<Vec<_>>();
    let working = threads
        .iter()
        .filter(|thread| model.thread_status(&thread.id) != ThreadStatus::Idle)
        .collect::<Vec<_>>();
    let connected = model.connection == ConnectionState::Connected;
    let pending = dialog.pending;

    let modal = widgets::dialog("delete-project").show(context, |ui| {
        ui.set_width(ui.ctx().content_rect().width().min(440.0) - 40.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.label(
            RichText::new("Delete this project?")
                .font(theme::medium(17.0))
                .color(theme::text_strong()),
        );
        let text = |ui: &mut Ui, text: String, color| {
            ui.add(
                egui::Label::new(RichText::new(text).font(theme::body(13.0)).color(color)).wrap(),
            );
        };
        let title = &project.title;
        let included = if archived > 0 {
            ", archived ones included,"
        } else {
            ""
        };
        let summary = match threads.len() {
            0 => format!("“{title}” has no threads. It is removed from Meridian."),
            1 => format!(
                "“{title}” and its thread{included} are deleted permanently, with messages, \
                 attachments and file history."
            ),
            count => format!(
                "“{title}” and all {count} of its threads{included} are deleted permanently, \
                 with messages, attachments and file history."
            ),
        };
        text(ui, summary, theme::text_muted());
        match branches.as_slice() {
            [] => {}
            [branch] => text(
                ui,
                format!(
                    "Its worktree is removed, including uncommitted changes. Commits stay on \
                     branch {branch}."
                ),
                theme::text_muted(),
            ),
            many => text(
                ui,
                format!(
                    "{} worktrees are removed, including uncommitted changes. Commits stay on \
                     their branches.",
                    many.len()
                ),
                theme::text_muted(),
            ),
        }
        text(
            ui,
            format!("Files in {} are not touched.", project.workspace_root),
            theme::text_muted(),
        );
        match working.as_slice() {
            [] => {}
            [thread] => text(
                ui,
                format!(
                    "“{}” is still working. Stop it before deleting the project.",
                    thread.title
                ),
                theme::danger(),
            ),
            many => text(
                ui,
                format!(
                    "{} threads are still working. Stop them before deleting the project.",
                    many.len()
                ),
                theme::danger(),
            ),
        }
        if let Some(error) = &dialog.error {
            text(ui, error.clone(), theme::danger());
        }
        ui.add_space(6.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let label = if pending {
                "Deleting…"
            } else {
                "Delete project"
            };
            let delete = ui
                .add_enabled_ui(connected && !pending && working.is_empty(), |ui| {
                    widgets::button(ui, ButtonKind::Danger, Some(Icon::Trash), label)
                })
                .inner
                .clicked();
            let cancel = ui
                .add_enabled_ui(!pending, |ui| {
                    widgets::button(ui, ButtonKind::Secondary, None, "Cancel")
                })
                .inner
                .clicked();
            (delete, cancel)
        })
        .inner
    });
    let (delete, cancel) = modal.inner;
    if delete && !pending {
        dialog.pending = true;
        dialog.error = None;
        outbox.push(ClientCommand::DeleteProject {
            project_id: dialog.project_id.clone(),
        });
    }
    pending || !(cancel || modal.should_close())
}

/// Asks to delete an archived thread. Returns `Some(true)` to delete,
/// `Some(false)` once dismissed, and `None` while it stays open.
pub(crate) fn confirm_thread(context: &Context, thread: &Thread, connected: bool) -> Option<bool> {
    let managed_branch = managed_branch(thread);
    let modal = widgets::dialog("delete-thread").show(context, |ui| {
        ui.set_width(ui.ctx().content_rect().width().min(420.0) - 40.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.label(
            RichText::new("Delete this thread?")
                .font(theme::medium(17.0))
                .color(theme::text_strong()),
        );
        let body = |ui: &mut Ui, text: String| {
            ui.label(RichText::new(text).font(theme::body(13.0)).color(theme::text_muted()));
        };
        body(
            ui,
            format!(
                "“{}” and its messages, attachments and file history are deleted permanently.",
                thread.title
            ),
        );
        if let Some(branch) = managed_branch {
            body(
                ui,
                format!(
                    "Its worktree is removed, including uncommitted changes. Commits stay on branch {branch}."
                ),
            );
        }
        ui.add_space(6.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let delete = ui
                .add_enabled_ui(connected, |ui| {
                    widgets::button(ui, ButtonKind::Danger, Some(Icon::Trash), "Delete")
                })
                .inner
                .clicked();
            let cancel = widgets::button(ui, ButtonKind::Secondary, None, "Cancel").clicked();
            (delete, cancel)
        })
        .inner
    });
    let (delete, cancel) = modal.inner;
    (delete || cancel || modal.should_close()).then_some(delete)
}
