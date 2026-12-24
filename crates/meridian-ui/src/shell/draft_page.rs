use super::view_state::{ComposerKey, PendingMessage};
use super::{Shell, column, derive_title, draft_heading};
use crate::add_project::{self, Origin};
use crate::attachments::SelectedAttachment;
use crate::chrome::drag_area;
use crate::client::ClientCommand;
use crate::composer::{self, ComposerInput, SettingChange};
use crate::model::ConnectionState;
use crate::widgets::{self, ButtonKind, Icon};
use crate::{pickers, theme};
use egui::{RichText, Sense, Ui, vec2};
use meridian_core::domain::ModelSelection;
use meridian_core::ids::{MessageId, ThreadId};
use meridian_core::orchestration::MessageInput;
use meridian_server::CreateThreadInput;

impl Shell {
    pub(super) fn draft_view(&mut self, ui: &mut Ui) {
        let top = self.top_inset;
        drag_area(
            ui,
            egui::Rect::from_min_size(ui.max_rect().min, vec2(ui.available_width(), top.max(28.0))),
            "draft-drag",
        );
        let Some(project) = self.model.selected_project().cloned() else {
            return;
        };
        let mut settings = self
            .view
            .draft
            .clone()
            .unwrap_or_else(|| self.default_settings());
        let key = ComposerKey::Draft(project.id.clone());
        let mut draft = self.view.composers.remove(&key).unwrap_or_default();
        let sending = self.composer_sending(&key);
        let accept_drop = self.accepts_file_drop();
        let focus = std::mem::take(&mut self.view.focus_composer);
        let branch = self.workspace_branch(ui, &project.id, None, Some(&project.workspace_root));
        ui.add_space((ui.available_height() * 0.26).max(40.0));
        let output = column(ui, theme::COLUMN_WIDTH, |ui| {
            draft_heading::show(ui, &project);
            let provider_name = self
                .model
                .provider(&settings.provider)
                .map_or(settings.provider.clone(), |provider| {
                    provider.display_name.clone()
                });
            let hint = format!("Ask {provider_name} to build, fix, or explain…");
            let can_submit = self.model.connection == ConnectionState::Connected;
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
                    busy: false,
                    can_submit,
                    can_stop: false,
                    can_steer: false,
                    worktree_prepared: false,
                    cwd: Some(project.workspace_root.clone()),
                    branch: branch.as_deref(),
                    request_focus: focus,
                    hint: &hint,
                    compact: false,
                    motion: self.motion,
                    context_usage: None,
                },
                &mut self.outbox,
            )
        });
        self.view.composers.insert(key.clone(), draft);
        if let Some(preview) = output.preview {
            self.view.preview = Some(preview);
        }
        if let Some(change) = output.change {
            match change {
                SettingChange::Provider { id, model } => {
                    settings.provider = id;
                    settings.model = model;
                    settings.effort = None;
                }
                SettingChange::Model(model) => {
                    settings.model = model;
                    settings.effort = None;
                }
                SettingChange::Effort(effort) => settings.effort = effort,
                SettingChange::WorktreeIsolation(isolate) => settings.worktree_isolation = isolate,
                SettingChange::RuntimeMode(mode) => settings.runtime_mode = mode,
                SettingChange::InteractionMode(mode) => settings.interaction_mode = mode,
            }
            self.view.draft = Some(settings.clone());
        }
        if let Some(draft) = output.submit {
            let thread_id = ThreadId::new();
            let message_id = MessageId::new();
            let title = if draft.text.is_empty() {
                derive_title(
                    draft
                        .files
                        .first()
                        .map(SelectedAttachment::name)
                        .unwrap_or_default(),
                )
            } else {
                derive_title(&draft.text)
            };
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
            self.outbox.push(ClientCommand::CreateThread(
                Box::new(CreateThreadInput {
                    thread_id: thread_id.clone(),
                    project_id: project.id.clone(),
                    title,
                    model_selection: ModelSelection {
                        provider_instance_id: settings.provider.clone(),
                        model: settings.model.clone(),
                        options: settings
                            .effort
                            .as_ref()
                            .map(|effort| {
                                [("effort".to_owned(), serde_json::Value::from(effort.clone()))]
                                    .into_iter()
                                    .collect()
                            })
                            .unwrap_or_default(),
                    },
                    runtime_mode: settings.runtime_mode.clone(),
                    interaction_mode: settings.interaction_mode.clone(),
                    branch: None,
                    worktree_path: None,
                    worktree_isolation: settings.worktree_isolation,
                    initial_message: Some(MessageInput {
                        message_id,
                        text,
                        attachments: vec![],
                        output_schema: None,
                    }),
                }),
                files,
            ));
        }
    }

    pub(super) fn welcome(&mut self, ui: &mut Ui) {
        drag_area(
            ui,
            egui::Rect::from_min_size(ui.max_rect().min, vec2(ui.available_width(), 28.0)),
            "welcome-drag",
        );
        ui.add_space((ui.available_height() * 0.24).max(40.0));
        column(ui, 520.0, |ui| {
            widgets::logomark(ui, 40.0);
            ui.add_space(20.0);
            ui.label(
                RichText::new("Run coding agents on your own folders")
                    .font(theme::medium(24.0))
                    .color(theme::text_strong()),
            );
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Each thread keeps the conversation, tool calls, diffs and approvals \
                         from one agent, saved on this machine. Add a project folder to start \
                         the first one.",
                    )
                    .font(theme::body(14.0))
                    .color(theme::text_muted()),
                )
                .wrap(),
            );
            ui.add_space(24.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let keys = add_project::open_shortcut();
                if add_project::shortcut_button(ui, "Open folder…", keys).clicked() {
                    self.browse_for_project();
                }
                let paste = widgets::button(ui, ButtonKind::Secondary, None, "Paste a path");
                if paste.clicked() {
                    let origin = Origin::Below(paste.rect);
                    let (model, motion) = (&self.model, self.motion);
                    self.view
                        .adds
                        .toggle(origin, model, motion, &mut self.outbox);
                }
            });
            ui.add_space(14.0);
            ui.label(
                RichText::new("or drag a folder onto this window")
                    .font(theme::body(12.0))
                    .color(theme::text_faint()),
            );
            let agents = self
                .model
                .providers
                .iter()
                .filter(|provider| provider.instance_id != "replay")
                .collect::<Vec<_>>();
            ui.add_space(40.0);
            widgets::caption(
                ui,
                if agents.is_empty() {
                    "No agents turned on"
                } else {
                    "Agents found on this machine"
                },
            );
            ui.add_space(8.0);
            if agents.is_empty() {
                if widgets::button(ui, ButtonKind::Ghost, Some(Icon::Bot), "Manage agents")
                    .clicked()
                {
                    self.open_agent_settings();
                    ui.ctx().request_repaint();
                }
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(16.0, 8.0);
                for provider in agents {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (mark, _) = ui.allocate_exact_size(
                            egui::Vec2::splat(widgets::ICON_LABEL),
                            Sense::hover(),
                        );
                        pickers::provider_mark(&provider.instance_id).paint(
                            ui,
                            mark,
                            theme::text_muted(),
                        );
                        ui.label(
                            RichText::new(&provider.display_name)
                                .font(theme::body(13.0))
                                .color(theme::text()),
                        );
                    });
                }
            });
        });
    }
}
