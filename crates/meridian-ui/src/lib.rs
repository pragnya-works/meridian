//! Native Meridian desktop UI.

pub mod client;

use client::{ClientCommand, ClientUpdate, UiClient};
use egui::{CentralPanel, SidePanel, TopBottomPanel};
use meridian_core::domain::{Project, Thread, ThreadState};
use meridian_core::ids::{ProjectId, ThreadId};

pub fn run() -> eframe::Result<()> {
    let options = eframe::NativeOptions::default();
    eframe::run_native(
        "Meridian",
        options,
        Box::new(|_creation| Ok(Box::new(MeridianApp::default()))),
    )
}

struct MeridianApp {
    server_url: String,
    auth_token: String,
    client: Option<UiClient>,
    status: String,
    projects: Vec<Project>,
    threads: Vec<Thread>,
    selected_project: Option<ProjectId>,
    selected_thread: Option<ThreadId>,
    thread_state: Option<ThreadState>,
    project_title: String,
    workspace_root: String,
    thread_title: String,
    provider_instance_id: String,
    model: String,
    composer: String,
}

impl Default for MeridianApp {
    fn default() -> Self {
        Self {
            server_url: "http://127.0.0.1:7373".to_owned(),
            auth_token: String::new(),
            client: None,
            status: "not connected".to_owned(),
            projects: vec![],
            threads: vec![],
            selected_project: None,
            selected_thread: None,
            thread_state: None,
            project_title: "Default project".to_owned(),
            workspace_root: std::env::current_dir()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "/tmp".to_owned()),
            thread_title: "New thread".to_owned(),
            provider_instance_id: "replay".to_owned(),
            model: "replay-small".to_owned(),
            composer: String::new(),
        }
    }
}

impl MeridianApp {
    fn send(&self, command: ClientCommand) {
        if let Some(client) = &self.client {
            let _ = client.commands.send(command);
        }
    }

    fn drain_updates(&mut self) {
        let Some(client) = &self.client else { return };
        while let Ok(update) = client.updates.try_recv() {
            match update {
                ClientUpdate::Connected => self.status = "connected".to_owned(),
                ClientUpdate::Error(error) => self.status = error,
                ClientUpdate::Projects(projects) => {
                    if self.selected_project.is_none() {
                        self.selected_project = projects.first().map(|project| project.id.clone());
                    }
                    self.projects = projects;
                }
                ClientUpdate::Threads(threads) => self.threads = threads,
                ClientUpdate::ThreadState(state) => self.thread_state = Some(*state),
                ClientUpdate::Events(_) => {}
                ClientUpdate::Disconnected => self.status = "disconnected".to_owned(),
            }
        }
    }
}

impl eframe::App for MeridianApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_updates();
        TopBottomPanel::top("top").show(context, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Meridian");
                ui.separator();
                ui.label(&self.status);
            });
        });

        if self.client.is_none() {
            CentralPanel::default().show(context, |ui| {
                ui.heading("Connect to a Meridian server");
                ui.label("Server URL");
                ui.text_edit_singleline(&mut self.server_url);
                ui.label("Master auth token");
                ui.add(egui::TextEdit::singleline(&mut self.auth_token).password(true));
                if ui.button("Connect").clicked() {
                    self.client = Some(UiClient::connect(
                        self.server_url.clone(),
                        self.auth_token.clone(),
                    ));
                    self.status = "connecting".to_owned();
                }
            });
            return;
        }

        SidePanel::left("sidebar")
            .resizable(true)
            .show(context, |ui| {
                ui.heading("Projects");
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.project_title);
                });
                ui.text_edit_singleline(&mut self.workspace_root);
                if ui.button("Create project").clicked() {
                    self.send(ClientCommand::CreateProject {
                        title: self.project_title.clone(),
                        workspace_root: self.workspace_root.clone(),
                    });
                }
                for project in self.projects.clone() {
                    let selected = self.selected_project.as_ref() == Some(&project.id);
                    if ui.selectable_label(selected, &project.title).clicked() {
                        self.selected_project = Some(project.id.clone());
                    }
                }
                ui.separator();
                ui.heading("Threads");
                ui.text_edit_singleline(&mut self.thread_title);
                ui.horizontal(|ui| {
                    ui.label("Provider");
                    ui.text_edit_singleline(&mut self.provider_instance_id);
                });
                ui.horizontal(|ui| {
                    ui.label("Model");
                    ui.text_edit_singleline(&mut self.model);
                });
                if ui.button("Create thread").clicked()
                    && let Some(project_id) = self.selected_project.clone()
                {
                    self.send(ClientCommand::CreateThread {
                        project_id,
                        title: self.thread_title.clone(),
                        provider_instance_id: self.provider_instance_id.clone(),
                        model: (!self.model.trim().is_empty())
                            .then(|| self.model.trim().to_owned()),
                    });
                }
                for thread in self.threads.clone() {
                    let selected = self.selected_thread.as_ref() == Some(&thread.id);
                    if ui.selectable_label(selected, &thread.title).clicked() {
                        self.selected_thread = Some(thread.id.clone());
                        self.send(ClientCommand::SelectThread(thread.id));
                    }
                }
            });

        CentralPanel::default().show(context, |ui| {
            ui.heading(
                self.thread_state
                    .as_ref()
                    .and_then(|state| state.thread.as_ref())
                    .map(|thread| thread.title.as_str())
                    .unwrap_or("Select a thread"),
            );
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if let Some(state) = &self.thread_state {
                        for item in &state.turn_items {
                            let role = match item.kind {
                                meridian_core::domain::TurnItemKind::UserMessage => "You",
                                meridian_core::domain::TurnItemKind::AssistantMessage => "Agent",
                                meridian_core::domain::TurnItemKind::ToolCall => "Tool",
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
                                    if ui.button("Allow").clicked() {
                                        self.send(ClientCommand::ResolvePermission {
                                            thread_id: request.thread_id.clone(),
                                            request_id: request.id.clone(),
                                            decision:
                                                meridian_core::domain::PermissionDecision::Accept,
                                        });
                                    }
                                    if ui.button("Decline").clicked() {
                                        self.send(ClientCommand::ResolvePermission {
                                            thread_id: request.thread_id.clone(),
                                            request_id: request.id.clone(),
                                            decision:
                                                meridian_core::domain::PermissionDecision::Decline,
                                        });
                                    }
                                });
                            });
                        }
                        for run in &state.runs {
                            ui.small(format!("run {}: {:?}", run.ordinal, run.status));
                        }
                    } else {
                        ui.label("No thread selected");
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.composer).desired_width(f32::INFINITY),
                );
                let send_clicked = ui.button("Send").clicked();
                let enter_pressed =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if (send_clicked || enter_pressed)
                    && let Some(thread_id) = self.selected_thread.clone()
                {
                    let text = self.composer.trim().to_owned();
                    if !text.is_empty() {
                        self.send(ClientCommand::SendMessage { thread_id, text });
                        self.composer.clear();
                    }
                }
            });
        });
        context.request_repaint_after(std::time::Duration::from_millis(100));
    }
}
