//! Native Meridian desktop UI.

pub mod client;
pub mod model;

use client::{ClientCommand, UiClient};
use egui::{CentralPanel, SidePanel, TopBottomPanel};
use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, RuntimeMode, TurnItemKind,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_server::CreateThreadInput;
use model::{AppModel, ConnectionState, ModelCatalog};
use std::sync::Arc;

/// Where the UI finds its server. `meridian ui` starts one in-process and
/// passes its loopback address and a per-launch token.
pub struct ServerConnection {
    pub url: String,
    pub auth_token: String,
}

pub fn run(server: ServerConnection) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Meridian")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([860.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Meridian",
        options,
        Box::new(move |creation| {
            let context = creation.egui_ctx.clone();
            let client = UiClient::connect(
                server.url,
                server.auth_token,
                Arc::new(move || context.request_repaint()),
            );
            Ok(Box::new(MeridianApp::new(client)))
        }),
    )
}

struct MeridianApp {
    client: UiClient,
    model: AppModel,
    project_title: String,
    workspace_root: String,
    thread_title: String,
    provider_instance_id: String,
    model_id: String,
    composer: String,
}

impl MeridianApp {
    fn new(client: UiClient) -> Self {
        Self {
            client,
            model: AppModel::default(),
            project_title: "Default project".to_owned(),
            workspace_root: std::env::current_dir()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "/tmp".to_owned()),
            thread_title: "New thread".to_owned(),
            provider_instance_id: "replay".to_owned(),
            model_id: String::new(),
            composer: String::new(),
        }
    }

    fn send(&self, command: ClientCommand) {
        self.client.send(command);
    }

    fn send_all(&self, commands: Vec<ClientCommand>) {
        for command in commands {
            self.send(command);
        }
    }

    fn drain_updates(&mut self) {
        while let Ok(update) = self.client.updates.try_recv() {
            let follow_ups = self.model.apply(update);
            self.send_all(follow_ups);
        }
    }

    fn select_thread(&mut self, thread_id: ThreadId) {
        let commands = self.model.select_thread(thread_id);
        self.send_all(commands);
    }

    fn create_thread(&mut self, project_id: ProjectId) {
        let thread_id = ThreadId::new();
        let model = Some(self.model_id.trim().to_owned()).filter(|model| !model.is_empty());
        self.send(ClientCommand::CreateThread(Box::new(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: self.thread_title.clone(),
            model_selection: ModelSelection {
                provider_instance_id: self.provider_instance_id.clone(),
                model,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            initial_message: None,
        })));
        self.select_thread(thread_id);
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.heading("Projects");
        ui.text_edit_singleline(&mut self.project_title);
        ui.text_edit_singleline(&mut self.workspace_root);
        if ui.button("Create project").clicked() {
            self.send(ClientCommand::CreateProject {
                project_id: ProjectId::new(),
                title: self.project_title.clone(),
                workspace_root: self.workspace_root.clone(),
            });
        }
        for project in self.model.projects.clone() {
            let selected = self.model.selected_project.as_ref() == Some(&project.id);
            if ui.selectable_label(selected, &project.title).clicked() {
                self.model.select_project(project.id.clone());
            }
        }
        ui.separator();
        ui.heading("Threads");
        ui.text_edit_singleline(&mut self.thread_title);
        egui::ComboBox::from_label("Provider")
            .selected_text(&self.provider_instance_id)
            .show_ui(ui, |ui| {
                for provider in &self.model.providers {
                    ui.selectable_value(
                        &mut self.provider_instance_id,
                        provider.instance_id.clone(),
                        &provider.display_name,
                    );
                }
            });
        let cwd = self
            .model
            .selected_project()
            .map(|project| project.workspace_root.clone());
        if let Some(command) = self.model.ensure_models(&self.provider_instance_id, cwd) {
            self.send(command);
        }
        match self.model.models(&self.provider_instance_id) {
            Some(ModelCatalog::Ready(models)) if !models.is_empty() => {
                egui::ComboBox::from_label("Model")
                    .selected_text(if self.model_id.is_empty() {
                        "default"
                    } else {
                        &self.model_id
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.model_id, String::new(), "default");
                        for model in models {
                            ui.selectable_value(&mut self.model_id, model.id.clone(), &model.name);
                        }
                    });
            }
            Some(ModelCatalog::Loading) => {
                ui.spinner();
            }
            Some(ModelCatalog::Failed(error)) => {
                ui.small(error);
            }
            _ => {}
        }
        if ui.button("Create thread").clicked()
            && let Some(project_id) = self.model.selected_project.clone()
        {
            self.create_thread(project_id);
        }
        for thread in self.model.threads.clone() {
            let selected = self.model.selected_thread.as_ref() == Some(&thread.id);
            let label = format!(
                "{} · {:?}",
                thread.title,
                self.model.thread_status(&thread.id)
            );
            if ui.selectable_label(selected, label).clicked() {
                self.select_thread(thread.id);
            }
        }
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let Some(state) = &self.model.thread else {
            ui.label(if self.model.is_loading_thread() {
                "Loading…"
            } else {
                "No thread selected"
            });
            return;
        };
        let mut commands = vec![];
        for item in &state.turn_items {
            let role = match item.kind {
                TurnItemKind::UserMessage => "You",
                TurnItemKind::AssistantMessage => "Agent",
                TurnItemKind::ToolCall => "Tool",
                _ => "Activity",
            };
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label(role);
                    ui.small(format!("{:?}", item.status));
                });
                if let Some(title) = &item.title {
                    ui.strong(title);
                }
                if let Some(text) = &item.text {
                    ui.label(text);
                }
            });
        }
        for request in state
            .runtime_requests
            .iter()
            .filter(|request| request.resolved_at.is_none())
        {
            ui.group(|ui| {
                ui.strong("Approval required");
                ui.label(&request.prompt);
                ui.horizontal(|ui| {
                    for (label, decision) in [
                        ("Allow", PermissionDecision::Accept),
                        ("Decline", PermissionDecision::Decline),
                    ] {
                        if ui.button(label).clicked() {
                            commands.push(ClientCommand::ResolvePermission {
                                thread_id: request.thread_id.clone(),
                                request_id: request.id.clone(),
                                decision,
                            });
                        }
                    }
                });
            });
        }
        for run in &state.runs {
            ui.small(format!("run {}: {:?}", run.ordinal, run.status));
        }
        self.send_all(commands);
    }
}

impl eframe::App for MeridianApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_updates();
        TopBottomPanel::top("top").show(context, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Meridian");
                ui.separator();
                ui.label(match self.model.connection {
                    ConnectionState::Connecting => "connecting",
                    ConnectionState::Connected => "connected",
                    ConnectionState::Disconnected => "disconnected",
                });
                if let Some(error) = self.model.errors.last() {
                    ui.separator();
                    ui.colored_label(egui::Color32::LIGHT_RED, error);
                }
            });
        });

        SidePanel::left("sidebar")
            .resizable(true)
            .show(context, |ui| self.sidebar(ui));

        CentralPanel::default().show(context, |ui| {
            ui.heading(
                self.model
                    .selected_thread_summary()
                    .map(|thread| thread.title.as_str())
                    .unwrap_or("Select a thread"),
            );
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .max_height(ui.available_height() - 40.0)
                .show(ui, |ui| self.timeline(ui));
            ui.separator();
            ui.horizontal(|ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.composer).desired_width(f32::INFINITY),
                );
                let send_clicked = ui.button("Send").clicked();
                let enter_pressed =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if (send_clicked || enter_pressed)
                    && let Some(thread_id) = self.model.selected_thread.clone()
                {
                    let text = self.composer.trim().to_owned();
                    if !text.is_empty() {
                        self.send(ClientCommand::SendMessage {
                            thread_id,
                            message_id: MessageId::new(),
                            text,
                        });
                        self.composer.clear();
                    }
                }
            });
        });
    }
}
