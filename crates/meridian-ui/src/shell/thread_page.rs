use super::view_state::{ComposerKey, PendingMessage, TranscriptEnd};
use super::{HEADER_HEIGHT, Shell, column};
use crate::client::ClientCommand;
use crate::composer::{self, ComposerInput, SettingChange, TurnSettings};
use crate::model::ConnectionState;
use crate::timeline::{self, ForkControl, RewindControl, TimelineContext};
use crate::widgets::{self, ButtonKind};
use crate::{plan_dock, theme};
use chrono::{DateTime, Utc};
use egui::{CentralPanel, Frame, Id, Margin, Panel, RichText, Ui};
use meridian_core::domain::{ModelSelection, RunStatus, Thread};
use meridian_core::ids::{MessageId, ThreadId};
use meridian_server::UpdateThreadInput;

impl Shell {
    pub(super) fn thread_panels(
        &mut self,
        ui: &mut Ui,
        thread_id: &ThreadId,
        summary: Option<&Thread>,
        now: DateTime<Utc>,
    ) {
        let question_pending = self.model.thread.as_ref().is_some_and(|state| {
            state
                .runtime_requests
                .iter()
                .any(crate::user_input::is_pending)
        });
        let compact_composer = question_pending && ui.ctx().content_rect().height() < 660.0;
        Panel::top("thread-header")
            .exact_size(HEADER_HEIGHT)
            .show_separator_line(false)
            .frame(Frame::new())
            .show(ui, |ui| self.header(ui, summary, now));

        let beside = self.composer_fits_beside_side_panel(ui);
        if beside {
            self.side_panel(ui, thread_id, summary, now);
        }
        let dock =
            self.model.thread.as_ref().and_then(|state| {
                plan_dock::dock(ui.ctx(), state, now, &self.view.collapsed_plans)
            });
        let dock_height = dock.as_ref().map_or(0.0, plan_dock::Dock::height);
        let composer_frame = Frame::new().inner_margin(Margin {
            left: 0,
            right: 0,
            top: 8,
            bottom: 14,
        });
        let mut composer_panel = Panel::bottom("thread-composer")
            .show_separator_line(false)
            .frame(composer_frame);
        let placed_rest = self.view.composer_rest;
        if let Some(rest) = placed_rest {
            composer_panel = composer_panel
                .exact_size(rest + dock_height + composer_frame.total_margin().sum().y);
        }
        composer_panel.show(ui, |ui| {
            let Some(thread) = summary else { return };
            let Some(state) = self.model.thread.as_ref() else {
                return;
            };
            let settings = TurnSettings {
                provider: thread.model_selection.provider_instance_id.clone(),
                model: thread.model_selection.model.clone(),
                effort: thread
                    .model_selection
                    .options
                    .get("effort")
                    .and_then(|value| value.as_str().map(str::to_owned)),
                worktree_isolation: thread.worktree_isolation,
                runtime_mode: thread.runtime_mode.clone(),
                interaction_mode: thread.interaction_mode.clone(),
            };
            let context_usage = state
                .thread
                .as_ref()
                .and_then(|thread| thread.context_usage);
            let active = state.active_run();
            let active_run = active.map(|run| run.id.clone());
            let can_submit = self.model.connection == ConnectionState::Connected
                && !state.is_rewinding()
                && !self.rewind_pending(thread_id);
            let can_stop = can_submit
                && active.is_some_and(|run| {
                    matches!(
                        run.status,
                        RunStatus::Preparing
                            | RunStatus::Starting
                            | RunStatus::Running
                            | RunStatus::Waiting
                    )
                });
            let can_steer = can_submit
                && active.is_some_and(|run| run.status == RunStatus::Running)
                && self
                    .model
                    .provider(&settings.provider)
                    .is_some_and(|provider| provider.capabilities.steer);
            let empty = state.turn_items.is_empty();
            let provider_name = self
                .model
                .provider(&settings.provider)
                .map_or(settings.provider.clone(), |provider| {
                    provider.display_name.clone()
                });
            let hint = if empty {
                format!("Ask {provider_name} to build, fix, or explain…")
            } else {
                "Send a follow-up…".to_owned()
            };
            let cwd = thread.worktree_path.clone().or_else(|| {
                self.model
                    .project(&thread.project_id)
                    .map(|project| project.workspace_root.clone())
            });
            let focus = std::mem::take(&mut self.view.focus_composer);
            let key = ComposerKey::Thread(thread_id.clone());
            self.reconcile_queue_edit();
            let mut draft = self.view.composers.remove(&key).unwrap_or_default();
            let sending = self.composer_sending(&key);
            let accept_drop = self.accepts_file_drop() && thread.archived_at.is_none();
            let branch =
                self.workspace_branch(ui, &thread.project_id, Some(thread_id), cwd.as_deref());
            let column_top = ui.cursor().top();
            let can_rewind = self.can_rewind();
            let mut undo_rewind = false;
            let output = column(ui, theme::COLUMN_WIDTH, |ui| {
                if let Some(state) = self.model.thread.as_ref() {
                    undo_rewind = timeline::rewound_banner(ui, state, can_rewind);
                    if let Some(preview) = composer::show_queue(
                        ui,
                        state,
                        active_run.as_ref().filter(|_| can_steer),
                        &mut self.view.queue_edit,
                        can_submit,
                        &mut self.outbox,
                    ) {
                        self.view.preview = Some(preview);
                    }
                    if let Some(command) = self.view.question_drafts.show(ui, state, can_submit) {
                        self.outbox.push(command);
                    }
                }
                if let Some(dock) = &dock {
                    dock.show(ui, &mut self.view.collapsed_plans);
                }
                composer::show(
                    ui,
                    &mut self.model,
                    ComposerInput {
                        draft: &mut draft,
                        pick_files: &*self.pick_files,
                        image_jobs: &self.image_jobs,
                        preview_jobs: &self.preview_jobs,
                        accept_drop,
                        sending,
                        settings: &settings,
                        busy: active_run.is_some(),
                        can_submit,
                        can_stop,
                        can_steer,
                        worktree_prepared: thread.worktree_path.is_some(),
                        cwd: cwd.clone(),
                        branch: branch.as_deref(),
                        request_focus: focus,
                        hint: &hint,
                        compact: compact_composer,
                        motion: self.motion,
                        context_usage,
                    },
                    &mut self.outbox,
                )
            });
            let rest = ui.cursor().top() - column_top - ui.spacing().item_spacing.y - dock_height;
            if placed_rest.is_none_or(|placed| (placed - rest).abs() > 0.5) {
                widgets::redo_pass(ui.ctx(), "the composer panel changed height");
            }
            self.view.composer_rest = Some(rest);
            self.view.composers.insert(key.clone(), draft);
            if let Some(preview) = output.preview {
                self.view.preview = Some(preview);
            }
            if let Some(change) = output.change {
                self.outbox
                    .push(ClientCommand::UpdateThread(Box::new(update_for(
                        thread, change,
                    ))));
            }
            if undo_rewind {
                self.undo_rewind(thread_id);
            }
            if let Some(draft) = output.submit {
                self.forget_rewind(thread_id);
                let message_id = MessageId::new();
                let text = draft.text.clone();
                let files = draft.files.clone();
                self.view.pending_messages.insert(
                    message_id.clone(),
                    PendingMessage {
                        key,
                        thread_id: thread_id.clone(),
                        draft,
                    },
                );
                let command = if output.steer
                    && let Some(target_run_id) = active_run.clone()
                {
                    ClientCommand::SteerMessage {
                        thread_id: thread_id.clone(),
                        target_run_id,
                        message_id,
                        text,
                        files,
                    }
                } else {
                    ClientCommand::SendMessage {
                        thread_id: thread_id.clone(),
                        message_id,
                        text,
                        files,
                    }
                };
                self.outbox.push(command);
            }
            if output.stop
                && let Some(run_id) = active_run
            {
                self.outbox.push(ClientCommand::InterruptRun {
                    thread_id: thread_id.clone(),
                    run_id,
                });
            }
        });

        if !beside {
            self.side_panel(ui, thread_id, summary, now);
        }

        let root = self.thread_root(summary);
        let can_fork = self.can_fork();
        let can_rewind = self.can_rewind();
        CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
            if self.model.thread.is_some() && self.model.load_error().is_some() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("This thread may be out of date.")
                            .font(theme::body(13.0))
                            .color(theme::text_muted()),
                    );
                    if widgets::button(ui, ButtonKind::Secondary, None, "Try again").clicked() {
                        self.outbox.extend(self.model.reload_thread());
                    }
                });
            }
            let Some(state) = self.model.thread.as_ref() else {
                let Some(error) = self.model.load_error() else {
                    ui.centered_and_justified(|ui| {
                        widgets::spinner(ui, 18.0, theme::text_faint());
                    });
                    return;
                };
                if load_failed(ui, error) {
                    self.outbox.extend(self.model.reload_thread());
                }
                return;
            };
            if state.turn_items.is_empty() && state.runtime_requests.is_empty() {
                let origin = summary.and_then(|thread| thread.forked_from.as_ref());
                if let Some(origin) = origin {
                    let mut forks = ForkControl::new(&self.model.threads, false);
                    ui.add_space(24.0);
                    column(ui, theme::COLUMN_WIDTH, |ui| {
                        timeline::fork_origin(ui, origin, &mut forks);
                    });
                    if let Some(action) = forks.action {
                        self.act_on_fork(action, ui.ctx());
                        ui.ctx().request_repaint();
                    }
                }
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new("Send a message to start")
                            .font(theme::body(13.0))
                            .color(theme::text_faint()),
                    );
                });
                return;
            }
            let transcript_padding = if compact_composer { 10.0 } else { 24.0 };
            let mut file_selection = None;
            let shown_agent = self
                .view
                .agents
                .shown(thread_id)
                .filter(|_| !self.view.inspector.is_open(thread_id));
            let mut agent = shown_agent.clone();
            let mut fork = None;
            let mut rewind = None;
            let end_id = Id::unique(("timeline-end", thread_id));
            let viewport_height = ui.available_height();
            let mut transcript = egui::ScrollArea::vertical()
                .id_salt(("timeline", thread_id.to_string()))
                .stick_to_bottom(true)
                .min_scrolled_height(0.0)
                .auto_shrink([false, false]);
            let pin = ui
                .data(|data| data.get_temp::<TranscriptEnd>(end_id))
                .filter(|end| end.pinned && (end.viewport - viewport_height).abs() > 0.5);
            if let Some(end) = pin {
                transcript =
                    transcript.vertical_scroll_offset((end.content - viewport_height).max(0.0));
            }
            let control = self.model.agent_control(state, &mut self.view.agent_drafts);
            let scrolled = ui
                .scope(|ui| {
                    if pin.is_some() {
                        ui.spacing_mut().scroll.kinetic.rubber_band = false;
                    }
                    transcript.show(ui, |ui| {
                        ui.add_space(transcript_padding);
                        column(ui, theme::COLUMN_WIDTH, |ui| {
                            let mut cx = TimelineContext {
                                toggled: &mut self.view.toggled,
                                markdown: &mut self.view.markdown,
                                commands: &mut self.outbox,
                                preview: &mut self.view.preview,
                                preview_jobs: &self.preview_jobs,
                                file_selection: &mut file_selection,
                                agent: &mut agent,
                                control,
                                revert: &mut self.view.revert,
                                forks: ForkControl::new(&self.model.threads, can_fork),
                                rewind: RewindControl::new(can_rewind),
                                jump_to: self.view.jump_to.take(),
                                now,
                                motion: self.motion,
                            };
                            timeline::show(ui, state, &mut cx);
                            fork = cx.forks.action;
                            rewind = cx.rewind.action;
                        });
                        ui.add_space(transcript_padding);
                    })
                })
                .inner;
            let end = TranscriptEnd {
                viewport: scrolled.inner_rect.height(),
                content: scrolled.content_size.y,
                pinned: scrolled.state.clamped_offset().y
                    >= scrolled.content_size.y - scrolled.inner_rect.height() - 0.5,
            };
            ui.data_mut(|data| data.insert_temp(end_id, end));
            let viewport = ui.max_rect();
            fade(ui, viewport.with_max_y(viewport.top() + 16.0), true);
            fade(ui, viewport.with_min_y(viewport.bottom() - 24.0), false);
            if agent != shown_agent {
                match agent {
                    Some(agent) => self.show_agents(thread_id, Some(agent)),
                    None => self.view.agents.close(),
                }
                ui.ctx().request_repaint();
            }
            if let Some(action) = fork {
                self.act_on_fork(action, ui.ctx());
                ui.ctx().request_repaint();
            }
            if let Some(action) = rewind {
                self.act_on_rewind(action);
                ui.ctx().request_repaint();
            }
            if let Some(selection) = file_selection {
                self.view.inspector.open(
                    thread_id,
                    root.as_deref().map(std::path::Path::new),
                    selection,
                );
                ui.ctx().request_repaint();
            }
        });
    }
}

fn load_failed(ui: &mut Ui, error: &str) -> bool {
    let mut retry = false;
    column(ui, theme::COLUMN_WIDTH, |ui| {
        ui.add_space(ui.available_height() / 3.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("Couldn’t open this thread")
                    .font(theme::medium(14.0))
                    .color(theme::text()),
            );
            ui.add_space(6.0);
            let detail = RichText::new(error)
                .font(theme::body(13.0))
                .color(theme::text_muted());
            ui.add(egui::Label::new(detail).wrap());
            ui.add_space(14.0);
            retry = widgets::button(ui, ButtonKind::Secondary, None, "Try again").clicked();
        });
    });
    retry
}

fn update_for(thread: &Thread, change: SettingChange) -> UpdateThreadInput {
    let mut update = UpdateThreadInput {
        thread_id: thread.id.clone(),
        title: None,
        model_selection: None,
        runtime_mode: None,
        interaction_mode: None,
        worktree_isolation: None,
    };
    match change {
        SettingChange::Provider { id, model } => {
            update.model_selection = Some(ModelSelection {
                provider_instance_id: id,
                model,
                options: Default::default(),
            });
        }
        SettingChange::Model(model) => {
            let mut selection = ModelSelection {
                model,
                ..thread.model_selection.clone()
            };
            selection.options.remove("effort");
            selection.options.remove("reasoningEffort");
            update.model_selection = Some(selection);
        }
        SettingChange::Effort(effort) => {
            let mut selection = thread.model_selection.clone();
            if let Some(effort) = effort {
                selection
                    .options
                    .insert("effort".to_owned(), serde_json::Value::from(effort));
            } else {
                selection.options.remove("effort");
                selection.options.remove("reasoningEffort");
            }
            update.model_selection = Some(selection);
        }
        SettingChange::WorktreeIsolation(isolate) => update.worktree_isolation = Some(isolate),
        SettingChange::RuntimeMode(mode) => update.runtime_mode = Some(mode),
        SettingChange::InteractionMode(mode) => update.interaction_mode = Some(mode),
    }
    update
}

fn fade(ui: &Ui, rect: egui::Rect, top: bool) {
    let clear = egui::Color32::TRANSPARENT;
    let (upper, lower) = if top {
        (theme::bg(), clear)
    } else {
        (clear, theme::bg())
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), upper);
    mesh.colored_vertex(rect.right_top(), upper);
    mesh.colored_vertex(rect.left_bottom(), lower);
    mesh.colored_vertex(rect.right_bottom(), lower);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    ui.painter().add(mesh);
}
