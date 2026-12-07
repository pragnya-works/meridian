//! Agents dialog. Each row is an agent Meridian already knows how to start.
//! Enable turns it on when the command is installed on this machine. The
//! launch command, arguments, and protocol come from that agent. Nothing
//! here asks the user to type them.

use crate::client::{ClientCommand, ClientUpdate};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, Color32, Context, CornerRadius, Layout, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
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

    /// A new connection reloads the agents. The list on screen stays until
    /// the answer replaces it; only a failure to load is thrown away.
    pub(crate) fn on_connected(&mut self) {
        self.pending = true;
        if !matches!(self.inventory, Some(Ok(_))) {
            self.inventory = None;
        }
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
            ClientUpdate::AgentsChanged { result, .. } => {
                self.pending = false;
                match result {
                    Ok(inventory) => {
                        self.inventory = Some(Ok(inventory.clone()));
                        self.error = None;
                    }
                    // A failed change or rescan leaves the agents that were
                    // already listed and says what went wrong above them.
                    Err(message) if matches!(self.inventory, Some(Ok(_))) => {
                        self.error = Some(message.clone());
                    }
                    Err(message) => self.inventory = Some(Err(message.clone())),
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
        let width = (context.content_rect().width() - 96.0).clamp(360.0, 420.0);
        let height = (context.content_rect().height() - 160.0).max(240.0);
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
        // Clicks wait for the answer to the last one, but the controls only
        // look busy once it is slow, so a quick round trip blinks nothing.
        let busy = widgets::busy(ui, egui::Id::unique("agents-busy"), self.pending);
        let locked = busy || !connected;
        let (close, rescan) = header(ui, !locked, busy && self.inventory.is_some());
        if rescan && !self.pending {
            self.pending = true;
            commands.push(ClientCommand::ReloadAgents);
        }
        ui.add_space(12.0);
        if let Some(Ok(inventory)) = &self.inventory
            && let Some(warning) = &inventory.warning
        {
            note(ui, warning, theme::warning());
            ui.add_space(8.0);
        }
        if let Some(error) = &self.error {
            note(ui, error, theme::danger());
            ui.add_space(8.0);
        }
        search(ui, &mut self.query);
        ui.add_space(8.0);

        // The list keeps one height whatever it holds, so loading, a search
        // that narrows it and an answer that fills it never resize the
        // dialog or move the search field. A dialog lays out inside the room
        // it had on the last pass; the minimum lets the list claim its full
        // height there.
        let body = (height - 88.0).clamp(200.0, 400.0);
        egui::ScrollArea::vertical()
            .max_height(body)
            .min_scrolled_height(body)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                match self.inventory.clone() {
                    None if !busy => {}
                    None => {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            widgets::spinner(ui, 14.0, theme::text_faint());
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("Loading")
                                    .font(theme::body(13.0))
                                    .color(theme::text_muted()),
                            );
                        });
                    }
                    Some(Err(error)) => note(ui, &error, theme::danger()),
                    Some(Ok(inventory)) => {
                        let query = self.query.clone();
                        let mut toggle = None;
                        let (installed, missing) = split(&inventory, &query);
                        if !installed.is_empty() {
                            section(ui, "Installed");
                            for agent in &installed {
                                if let Some(enabled) = agent_row(ui, agent, locked) {
                                    toggle = Some((agent.id.clone(), enabled));
                                }
                            }
                        }
                        if !missing.is_empty() {
                            if !installed.is_empty() {
                                ui.add_space(12.0);
                            }
                            section(ui, "Not installed");
                            for agent in &missing {
                                if let Some(enabled) = agent_row(ui, agent, locked) {
                                    toggle = Some((agent.id.clone(), enabled));
                                }
                            }
                        }
                        if installed.is_empty() && missing.is_empty() {
                            ui.add_space(8.0);
                            let empty = if query.trim().is_empty() {
                                "No agents"
                            } else {
                                "No matches"
                            };
                            ui.label(
                                RichText::new(empty)
                                    .font(theme::body(13.0))
                                    .color(theme::text_muted()),
                            );
                        }
                        if let Some((id, enabled)) = toggle
                            && !self.pending
                        {
                            self.pending = true;
                            commands.push(ClientCommand::SetAgentEnabled { id, enabled });
                        }
                    }
                }
            });
        AgentsOutcome { close, commands }
    }
}

fn header(ui: &mut Ui, can_rescan: bool, rescanning: bool) -> (bool, bool) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        widgets::icon(ui, Icon::Robot, widgets::ICON_LABEL, theme::text_muted());
        ui.label(
            RichText::new("Agents")
                .font(theme::medium(17.0))
                .color(theme::text_strong()),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let close = widgets::icon_button(ui, Icon::Cross, 28.0, "Close agents").clicked();
            let rescan = ui
                .add_enabled_ui(can_rescan, |ui| {
                    widgets::button(ui, ButtonKind::Ghost, None, "Rescan")
                })
                .inner
                .on_hover_text("Look again for installed commands")
                .clicked();
            if rescanning {
                ui.add_space(6.0);
                widgets::spinner(ui, 14.0, theme::text_faint()).widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::ProgressIndicator,
                        true,
                        "Updating agents",
                    )
                });
            }
            (close, rescan)
        })
        .inner
    })
    .inner
}

fn search(ui: &mut Ui, query: &mut String) {
    widgets::input_bar().show(ui, |ui| {
        ui.horizontal(|ui| {
            const CLEAR: f32 = 24.0;
            ui.spacing_mut().item_spacing.x = 8.0;
            let id = ui.make_persistent_id("agent-search");
            let focused = ui.memory(|memory| memory.has_focus(id));
            widgets::icon(
                ui,
                Icon::Search,
                widgets::ICON_INLINE,
                if focused {
                    theme::text()
                } else {
                    theme::text_faint()
                },
            );
            let clear_space = if query.is_empty() {
                0.0
            } else {
                CLEAR + ui.spacing().item_spacing.x
            };
            ui.add(
                widgets::bar_text(query, "Search")
                    .id(id)
                    .desired_width((ui.available_width() - clear_space).max(0.0)),
            );
            if clear_space > 0.0
                && widgets::icon_button(ui, Icon::Cross, CLEAR, "Clear search").clicked()
            {
                query.clear();
            }
        });
    });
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

const ROW: f32 = 32.0;
const MARK: f32 = 16.0;

/// Draws one agent. Returns the new enabled value when its switch is clicked.
fn agent_row(ui: &mut Ui, agent: &AgentRecord, locked: bool) -> Option<bool> {
    let mut toggled = None;
    let installed = agent.resolved_path.is_some();
    let can_toggle = agent.origin != AgentOrigin::Launch && (installed || agent.enabled);
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW), Sense::hover());
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    if hover > 0.0 {
        ui.painter().rect_filled(
            rect.shrink2(vec2(0.0, 1.0)),
            CornerRadius::same(theme::RADIUS),
            Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
        );
    }
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(4.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            // A missing agent stays in the list, quieter than the ones that run.
            if !installed && !agent.enabled {
                ui.set_opacity(0.55);
            }
            let (mark, _) = ui.allocate_exact_size(vec2(MARK, MARK), Sense::hover());
            crate::pickers::provider_mark(&agent.id).paint(ui, mark, theme::text());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if can_toggle {
                    let label = if agent.enabled {
                        format!("Disable {}", agent.name)
                    } else {
                        format!("Enable {}", agent.name)
                    };
                    let response = ui
                        .add_enabled_ui(!locked, |ui| switch(ui, agent.enabled, &label))
                        .inner;
                    if response.clicked() {
                        toggled = Some(!agent.enabled);
                    }
                }
                if agent.enabled && !installed {
                    ui.label(
                        RichText::new("Missing")
                            .font(theme::body(12.0))
                            .color(theme::warning()),
                    );
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let color = if agent.enabled {
                        theme::text_strong()
                    } else {
                        theme::text()
                    };
                    widgets::truncated(
                        ui,
                        RichText::new(&agent.name)
                            .font(theme::medium(13.0))
                            .color(color),
                    );
                });
            });
        },
    );
    toggled
}

fn switch(ui: &mut Ui, on: bool, label: &str) -> egui::Response {
    const WIDTH: f32 = 32.0;
    const HEIGHT: f32 = 18.0;
    let (rect, response) = ui.allocate_exact_size(vec2(WIDTH, HEIGHT), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    let travel = widgets::ease(ui, response.id.with("on"), on);
    let track = if on {
        theme::primary().lerp_to_gamma(theme::primary_hover(), hover)
    } else {
        theme::bg().lerp_to_gamma(theme::surface(), hover)
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(9),
        track,
        Stroke::new(
            1.0,
            if on {
                theme::primary()
            } else {
                theme::border_strong()
            },
        ),
        StrokeKind::Inside,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(11),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Outside,
        );
    }
    let radius = 6.0;
    let knob = rect.left() + 2.0 + radius + (WIDTH - 4.0 - radius * 2.0) * travel;
    ui.painter().circle_filled(
        pos2(knob, rect.center().y),
        radius,
        if on {
            theme::on_primary()
        } else {
            theme::text_muted()
        },
    );
    if response.hovered() && ui.is_enabled() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(4.0);
    widgets::caption(ui, title);
    ui.add_space(2.0);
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
