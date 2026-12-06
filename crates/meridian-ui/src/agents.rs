//! Agents dialog. Each row is an agent Meridian already knows how to start.
//! Enable turns it on when the command is installed on this machine. The
//! launch command, arguments, and protocol come from that agent. Nothing
//! here asks the user to type them.

use crate::client::{AgentChange, ClientCommand, ClientUpdate};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, Color32, Context, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke, Ui, vec2,
};
use meridian_provider::agents::{AgentInventory, AgentOrigin, AgentRecord};

pub(crate) struct AgentsUi {
    inventory: Option<Result<AgentInventory, String>>,
    query: String,
    pending: bool,
    error: Option<String>,
}

pub(crate) struct AgentsOutcome {
    pub close: bool,
    pub commands: Vec<ClientCommand>,
}

impl AgentsUi {
    pub(crate) fn loading() -> Self {
        Self {
            inventory: None,
            query: String::new(),
            pending: true,
            error: None,
        }
    }

    pub(crate) fn on_connected(&mut self) {
        self.pending = true;
        self.inventory = None;
        self.error = None;
    }

    /// Folds a server update into the dialog. Returns whether the update
    /// belonged to it.
    pub(crate) fn apply(&mut self, update: &ClientUpdate) -> bool {
        match update {
            ClientUpdate::Disconnected => {
                self.pending = false;
                if self.inventory.is_none() {
                    self.inventory =
                        Some(Err("Disconnected before agents could be loaded.".into()));
                }
                false
            }
            ClientUpdate::AgentProbed(_) => true,
            ClientUpdate::AgentsChanged { kind, result } => {
                self.pending = false;
                match result {
                    Ok(inventory) => {
                        self.inventory = Some(Ok(inventory.clone()));
                        self.error = None;
                    }
                    Err(message) if *kind == AgentChange::Reload || self.inventory.is_none() => {
                        self.inventory = Some(Err(message.clone()));
                    }
                    Err(message) => self.error = Some(message.clone()),
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn show(&mut self, context: &Context, connected: bool) -> AgentsOutcome {
        let mut outcome = AgentsOutcome {
            close: false,
            commands: Vec::new(),
        };
        let width = (context.content_rect().width() - 96.0).clamp(360.0, 560.0);
        let height = (context.content_rect().height() - 168.0).max(220.0);
        let modal = widgets::dialog("agents").show(context, |ui| {
            ui.set_width(width);
            outcome = self.show_list(ui, connected, height);
        });
        if modal.should_close() {
            outcome.close = true;
        }
        outcome
    }

    fn show_list(&mut self, ui: &mut Ui, connected: bool, height: f32) -> AgentsOutcome {
        let mut commands = Vec::new();
        let close = widgets::dialog_header(ui, Icon::Robot, "Agents", "Close agents", true);
        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "Turn on an agent that is already installed. Meridian starts it with that agent’s own command.",
            )
            .font(theme::body(13.0))
            .color(theme::text_muted()),
        );
        ui.add_space(16.0);
        if let Some(Ok(inventory)) = &self.inventory
            && let Some(warning) = &inventory.warning
        {
            note(ui, warning, theme::warning());
            ui.add_space(12.0);
        }
        if let Some(error) = &self.error {
            note(ui, error, theme::danger());
            ui.add_space(12.0);
        }
        let search_label = ui.label(
            RichText::new("Search agents")
                .font(theme::medium(12.0))
                .color(theme::text_muted()),
        );
        ui.add_space(4.0);
        let search_width = ui.available_width();
        ui.allocate_ui_with_layout(
            vec2(search_width, 32.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                widgets::input_bar().show(ui, |ui| {
                    ui.set_width(search_width);
                    ui.add(
                        widgets::bar_text(&mut self.query, "Name or id")
                            .id(search_label.id.with("value"))
                            .desired_width(search_width),
                    )
                    .labelled_by(search_label.id);
                });
            },
        );
        ui.add_space(12.0);

        let body = height - 132.0;
        egui::ScrollArea::vertical()
            .max_height(body.max(120.0))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                match self.inventory.clone() {
                    None => {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            widgets::spinner(ui, 14.0, theme::text_faint());
                            ui.add_space(8.0);
                            ui.label(RichText::new("Loading agents…").color(theme::text_muted()));
                        });
                    }
                    Some(Err(error)) => note(ui, &error, theme::danger()),
                    Some(Ok(inventory)) => {
                        let query = self.query.clone();
                        let pending = self.pending || !connected;
                        let mut toggle = None;
                        let (installed, missing) = split(&inventory, &query);
                        if query.trim().is_empty() || !installed.is_empty() {
                            section(ui, "On this machine");
                            if installed.is_empty() {
                                ui.label(
                                    RichText::new("None of these agents are installed yet.")
                                        .font(theme::body(12.5))
                                        .color(theme::text_faint()),
                                );
                            }
                            for agent in &installed {
                                if let Some(enabled) = agent_row(ui, agent, pending) {
                                    toggle = Some((agent.id.clone(), enabled));
                                }
                            }
                            ui.add_space(8.0);
                        }
                        if query.trim().is_empty() || !missing.is_empty() {
                            section(ui, "Not installed");
                            if missing.is_empty() {
                                ui.label(
                                    RichText::new("Every known agent is on this machine.")
                                        .font(theme::body(12.5))
                                        .color(theme::text_faint()),
                                );
                            }
                            for agent in &missing {
                                if let Some(enabled) = agent_row(ui, agent, pending) {
                                    toggle = Some((agent.id.clone(), enabled));
                                }
                            }
                        }
                        if installed.is_empty() && missing.is_empty() {
                            ui.label(
                                RichText::new("No agents match that search.")
                                    .color(theme::text_muted()),
                            );
                        }
                        if let Some((id, enabled)) = toggle {
                            self.pending = true;
                            self.error = None;
                            commands.push(ClientCommand::SetAgentEnabled { id, enabled });
                        }
                    }
                }
            });

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let rescan = ui
                .add_enabled_ui(connected && !self.pending, |ui| {
                    widgets::button(ui, ButtonKind::Ghost, None, "Rescan")
                })
                .inner
                .on_hover_text("Look again for installed commands");
            if rescan.clicked() {
                self.pending = true;
                self.inventory = None;
                self.error = None;
                commands.push(ClientCommand::ReloadAgents);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new("Saved on this machine")
                        .font(theme::body(12.0))
                        .color(theme::text_faint()),
                );
            });
        });
        AgentsOutcome { close, commands }
    }
}

fn split(inventory: &AgentInventory, query: &str) -> (Vec<AgentRecord>, Vec<AgentRecord>) {
    let mut installed = Vec::new();
    let mut missing = Vec::new();
    for agent in &inventory.agents {
        if !matches_query(agent, query) {
            continue;
        }
        if agent.resolved_path.is_some() {
            installed.push(agent.clone());
        } else {
            missing.push(agent.clone());
        }
    }
    (installed, missing)
}

/// Draws one agent. Returns the new enabled value when its switch is clicked.
fn agent_row(ui: &mut Ui, agent: &AgentRecord, pending: bool) -> Option<bool> {
    let mut toggled = None;
    let can_toggle =
        agent.origin != AgentOrigin::Launch && (agent.resolved_path.is_some() || agent.enabled);
    Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.allocate_ui_with_layout(
                vec2(width, 36.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (dot, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                    widgets::paint_status_dot(ui, dot.center(), status_color(agent), false);
                    let switch_width = if can_toggle { 44.0 } else { 0.0 };
                    let text_width = (ui.available_width() - switch_width).max(0.0);
                    ui.allocate_ui_with_layout(
                        vec2(text_width, 36.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(text_width);
                            widgets::truncated(
                                ui,
                                RichText::new(&agent.name)
                                    .font(theme::medium(13.0))
                                    .color(theme::text_strong()),
                            );
                            widgets::truncated(
                                ui,
                                RichText::new(&agent.status).font(theme::body(12.0)).color(
                                    if agent.enabled && agent.resolved_path.is_none() {
                                        theme::warning()
                                    } else {
                                        theme::text_muted()
                                    },
                                ),
                            );
                        },
                    );
                    if can_toggle {
                        let label = if agent.enabled {
                            format!("Disable {}", agent.name)
                        } else {
                            format!("Enable {}", agent.name)
                        };
                        let response = ui
                            .add_enabled_ui(!pending, |ui| switch(ui, agent.enabled, &label))
                            .inner;
                        if response.clicked() {
                            toggled = Some(!agent.enabled);
                        }
                    }
                },
            );
        });
    toggled
}

fn switch(ui: &mut Ui, on: bool, label: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    let track = if on {
        theme::accent().lerp_to_gamma(theme::accent_strong(), hover)
    } else {
        theme::bg().lerp_to_gamma(theme::surface_hover(), hover)
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(10),
        track,
        Stroke::new(
            1.0,
            if on {
                theme::accent()
            } else {
                theme::border_strong()
            },
        ),
        egui::StrokeKind::Inside,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(12),
            Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Outside,
        );
    }
    let travel = rect.width() - 16.0 - 4.0;
    let knob = rect.left() + 2.0 + 8.0 + travel * if on { 1.0 } else { 0.0 };
    ui.painter().circle_filled(
        egui::pos2(knob, rect.center().y),
        7.0,
        if on {
            theme::text_strong()
        } else {
            theme::text_muted()
        },
    );
    if response.hovered() && ui.is_enabled() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn status_color(agent: &AgentRecord) -> Color32 {
    if agent.ready {
        theme::success()
    } else if agent.resolved_path.is_some() {
        theme::text_faint()
    } else if agent.enabled {
        theme::warning()
    } else {
        theme::text_faint()
    }
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(4.0);
    ui.label(
        RichText::new(title)
            .font(theme::medium(12.0))
            .color(theme::text_faint()),
    );
    ui.add_space(4.0);
}

fn note(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(egui::Label::new(RichText::new(text).font(theme::body(12.5)).color(color)).wrap());
}

fn matches_query(agent: &AgentRecord, query: &str) -> bool {
    let query = query.trim().to_ascii_lowercase();
    query.is_empty()
        || agent.name.to_ascii_lowercase().contains(&query)
        || agent.id.to_ascii_lowercase().contains(&query)
}
