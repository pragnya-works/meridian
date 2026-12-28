use super::Shell;
use super::view_state::{BranchStatus, Rename};
use crate::chrome::{self, drag_area};
use crate::client::ClientCommand;
use crate::emoji::cluster::{Editable, Field};
use crate::model::ConnectionState;
use crate::widgets::{self, Icon};
use crate::{pickers, sidebar, theme};
use chrono::{DateTime, Utc};
use egui::{Align, Key, Layout, RichText, Sense, Stroke, Ui, vec2};
use meridian_core::domain::Thread;
use meridian_core::ids::{ProjectId, ThreadId};
use meridian_server::UpdateThreadInput;
use std::time::Instant;

impl Shell {
    pub(super) fn header(&mut self, ui: &mut Ui, thread: Option<&Thread>, now: DateTime<Utc>) {
        let rect = ui.max_rect();
        drag_area(ui, rect, "header-drag");
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0_f32, theme::border()),
        );
        let Some(thread) = thread else { return };
        let lead = chrome::toggle_lead(self.sidebar_slide.rect(self.top_inset), rect, 20.0);
        let row = rect.shrink2(vec2(20.0, 0.0));
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(row.with_min_x(row.left() + lead))
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let menu = widgets::icon_button(ui, Icon::Dots, 28.0, "Thread actions");
                    let terminal_open = self.terminal_visible(&thread.id);
                    let terminal = widgets::icon_button_with(
                        ui,
                        Icon::Terminal,
                        28.0,
                        terminal_open,
                        "Terminal",
                        Some("Terminal"),
                    );
                    if terminal.clicked() {
                        self.toggle_terminal(&thread.id);
                        ui.ctx().request_repaint();
                    }
                    let files_open = self.view.inspector.is_open(&thread.id);
                    let files = widgets::icon_button_with(
                        ui,
                        Icon::File,
                        28.0,
                        files_open,
                        "Changed files",
                        Some("Changed files"),
                    );
                    if files.clicked() {
                        if files_open {
                            self.view.inspector.close();
                        } else {
                            self.view.inspector.open_changes(&thread.id);
                        }
                        ui.ctx().request_repaint();
                    }
                    self.agents_button(ui, &thread.id);
                    pickers::popover(&menu)
                        .width(200.0)
                        .align(egui::RectAlign::BOTTOM_END)
                        .show(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            if widgets::menu_item(
                                ui,
                                Some(Icon::Pencil),
                                "Rename thread",
                                theme::text(),
                            )
                            .clicked()
                            {
                                self.view.rename = Some(Rename {
                                    thread_id: thread.id.clone(),
                                    title: thread.title.clone(),
                                    focus: true,
                                });
                                ui.close();
                            }
                            if self.can_fork()
                                && self.model.can_branch()
                                && widgets::menu_item(
                                    ui,
                                    Some(Icon::Fork),
                                    "Branch thread",
                                    theme::text(),
                                )
                                .clicked()
                            {
                                self.fork_latest_turn();
                                ui.close();
                            }
                            let archived = thread.archived_at.is_some();
                            let (icon, label) = if archived {
                                (Icon::Undo, "Unarchive thread")
                            } else {
                                (Icon::Archive, "Archive thread")
                            };
                            if widgets::menu_item(ui, Some(icon), label, theme::text()).clicked() {
                                self.outbox.push(ClientCommand::SetArchived {
                                    thread_id: thread.id.clone(),
                                    archived: !archived,
                                });
                                ui.close();
                            }
                            if archived
                                && widgets::menu_item(
                                    ui,
                                    Some(Icon::Trash),
                                    "Delete thread…",
                                    theme::danger(),
                                )
                                .clicked()
                            {
                                self.view.delete = Some(thread.id.clone());
                                ui.close();
                            }
                        });
                    self.header_badges(ui, thread, now);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        self.header_title(ui, thread);
                    });
                });
            },
        );
    }

    fn header_badges(&self, ui: &mut Ui, thread: &Thread, now: DateTime<Utc>) {
        ui.add_space(4.0);
        pickers::agent_badge(ui, &self.model, thread);
        if let Some(notice) = sidebar::deletion_notice(thread, now) {
            ui.add_space(8.0);
            widgets::pill(ui, "Archived", theme::text_muted(), theme::surface_hover())
                .on_hover_text(notice);
        }
    }

    fn header_title(&mut self, ui: &mut Ui, thread: &Thread) {
        if let Some(rename) = self
            .view
            .rename
            .as_mut()
            .filter(|rename| rename.thread_id == thread.id)
        {
            let response = ui.add(Field(
                egui::TextEdit::singleline(&mut Editable(&mut rename.title))
                    .font(theme::medium(14.0))
                    .desired_width(ui.available_width().min(340.0)),
            ));
            if rename.focus {
                response.request_focus();
                rename.focus = false;
            }
            let cancel = ui.input(|input| input.key_pressed(Key::Escape));
            if cancel {
                self.view.rename = None;
            } else if response.lost_focus() {
                let title = rename.title.trim().to_owned();
                if !title.is_empty() && title != thread.title {
                    self.outbox
                        .push(ClientCommand::UpdateThread(Box::new(UpdateThreadInput {
                            thread_id: thread.id.clone(),
                            title: Some(title),
                            model_selection: None,
                            runtime_mode: None,
                            interaction_mode: None,
                            worktree_isolation: None,
                        })));
                }
                self.view.rename = None;
            }
        } else {
            let title = ui
                .add(
                    egui::Label::new(
                        RichText::new(&thread.title)
                            .font(theme::medium(14.0))
                            .color(theme::text_strong()),
                    )
                    .truncate()
                    .sense(Sense::click()),
                )
                .on_hover_text("Double-click to rename");
            if title.double_clicked() {
                self.view.rename = Some(Rename {
                    thread_id: thread.id.clone(),
                    title: thread.title.clone(),
                    focus: true,
                });
            }
        }
    }

    pub(super) fn workspace_branch(
        &mut self,
        ui: &Ui,
        project_id: &ProjectId,
        thread_id: Option<&ThreadId>,
        cwd: Option<&str>,
    ) -> Option<String> {
        cwd.filter(|_| self.model.connection == ConnectionState::Connected)
            .and_then(|cwd| {
                let now = Instant::now();
                let status = self
                    .view
                    .branches
                    .entry(cwd.to_owned())
                    .or_insert(BranchStatus {
                        name: None,
                        refresh_at: Some(now),
                    });
                if let Some(refresh_at) = status.refresh_at {
                    if refresh_at > now {
                        ui.ctx().request_repaint_after(refresh_at - now);
                    } else {
                        status.refresh_at = None;
                        self.outbox.push(ClientCommand::LoadWorkspaceBranch {
                            project_id: project_id.clone(),
                            thread_id: thread_id.cloned(),
                            cwd: cwd.to_owned(),
                        });
                    }
                }
                status.name.clone()
            })
    }
}
