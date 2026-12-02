//! Left navigation: projects, their threads with live status, and the
//! connection footer.

use crate::client::ClientCommand;
use crate::model::{AppModel, ConnectionState, ThreadStatus};
use crate::shell::ViewState;
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use chrono::{DateTime, Utc};
use egui::{
    Align, CornerRadius, Frame, Key, Layout, Margin, Modifiers, RichText, Sense, Stroke, Ui, vec2,
};
use meridian_core::ids::ProjectId;

pub enum SidebarAction {
    NewThread(Option<ProjectId>),
    AddProject,
    BrowseForProject,
    CustomModels,
}

pub(crate) struct ProjectForm {
    pub path: String,
    pub focus: bool,
    pub pending: Option<ProjectId>,
    pub error: Option<String>,
}

impl Default for ProjectForm {
    fn default() -> Self {
        Self {
            path: String::new(),
            focus: true,
            pending: None,
            error: None,
        }
    }
}

pub fn show(
    ui: &mut Ui,
    model: &mut AppModel,
    view: &mut ViewState,
    commands: &mut Vec<ClientCommand>,
    now: DateTime<Utc>,
    top_inset: f32,
) -> Option<SidebarAction> {
    let mut action = None;
    crate::shell::drag_region(ui, top_inset.max(14.0));

    ui.horizontal(|ui| {
        ui.add_space(4.0);
        widgets::logomark(ui, 20.0);
        ui.label(
            RichText::new("Meridian")
                .font(theme::semibold(15.0))
                .color(theme::TEXT_STRONG),
        );
    });
    ui.add_space(14.0);

    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "New thread")
    });
    let fill = if response.hovered() {
        theme::SURFACE_HOVER
    } else {
        theme::SURFACE
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS),
        fill,
        Stroke::new(1.0_f32, theme::BORDER),
        egui::StrokeKind::Inside,
    );
    widgets::paint_icon(
        ui,
        egui::Rect::from_center_size(
            egui::pos2(rect.left() + 18.0, rect.center().y),
            egui::Vec2::splat(widgets::ICON_LABEL),
        ),
        Icon::Compose,
        theme::TEXT,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 34.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        "New thread",
        theme::medium(13.0),
        theme::TEXT_STRONG,
    );
    ui.painter().text(
        egui::pos2(rect.right() - 12.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        shortcut_label(),
        theme::body(11.5),
        theme::TEXT_FAINT,
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        action = Some(SidebarAction::NewThread(model.selected_project.clone()));
    }
    ui.add_space(18.0);

    let add = ui
        .horizontal(|ui| {
            ui.add_space(6.0);
            ui.label(
                RichText::new("Projects")
                    .font(theme::semibold(13.0))
                    .color(theme::TEXT_STRONG),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(view.add_project.is_none(), |ui| {
                    widgets::button(ui, ButtonKind::Ghost, Some(Icon::Plus), "Add")
                })
                .inner
            })
            .inner
        })
        .inner;
    if add.clicked() {
        view.add_project = Some(ProjectForm::default());
    }

    if let Some(form) = &mut view.add_project {
        let (close, form_action) = project_form(ui, form, &model.connection);
        if close {
            view.add_project = None;
            add.request_focus();
        } else if form_action.is_some() {
            action = form_action;
        }
        ui.add_space(8.0);
    }

    let footer_height = 72.0;
    let list_height = (ui.available_height() - footer_height).max(0.0);
    egui::ScrollArea::vertical()
        .id_salt("sidebar-list")
        .max_height(list_height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let projects = model.projects.clone();
            if projects.is_empty()
                && view.add_project.is_none()
                && model.connection == ConnectionState::Connected
            {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("No projects yet")
                            .font(theme::body(12.5))
                            .color(theme::TEXT_MUTED),
                    );
                });
            }
            for project in projects {
                let collapsed = view.collapsed_projects.contains(&project.id);
                let threads = model
                    .threads
                    .iter()
                    .filter(|thread| thread.project_id == project.id)
                    .filter(|thread| view.show_archived || thread.archived_at.is_none())
                    .cloned()
                    .collect::<Vec<_>>();
                let selected_project = model.selected_project.as_ref() == Some(&project.id)
                    && model.selected_thread.is_none();
                let (response, _) =
                    widgets::row(ui, selected_project, 30.0, &project.title, |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        widgets::icon(
                            ui,
                            if collapsed {
                                Icon::ChevronRight
                            } else {
                                Icon::ChevronDown
                            },
                            widgets::ICON_INDICATOR,
                            theme::TEXT_MUTED,
                        );
                        widgets::icon(ui, Icon::Folder, widgets::ICON_INLINE, theme::TEXT_MUTED);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !threads.is_empty() {
                                ui.label(
                                    RichText::new(threads.len().to_string())
                                        .font(theme::body(11.5))
                                        .color(theme::TEXT_FAINT),
                                );
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                widgets::truncated(
                                    ui,
                                    RichText::new(&project.title)
                                        .font(theme::medium(13.0))
                                        .color(theme::TEXT),
                                );
                            });
                        });
                    });
                let response = response.on_hover_text(&project.workspace_root);
                if response.clicked() {
                    if (model.selected_project.as_ref() == Some(&project.id) || collapsed)
                        && !view.collapsed_projects.remove(&project.id)
                    {
                        view.collapsed_projects.insert(project.id.clone());
                    }
                    model.select_project(project.id.clone());
                }
                if collapsed {
                    continue;
                }
                for thread in &threads {
                    let selected = model.selected_thread.as_ref() == Some(&thread.id);
                    let status = model.thread_status(&thread.id);
                    let (response, _) = widgets::row(ui, selected, 30.0, &thread.title, |ui| {
                        ui.add_space(17.0);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        match status {
                            ThreadStatus::Working if thread.queue_paused => {
                                widgets::status_dot(ui, theme::WARNING, false);
                            }
                            ThreadStatus::Working => widgets::status_dot(ui, theme::ACCENT, true),
                            ThreadStatus::NeedsApproval => {
                                widgets::status_dot(ui, theme::WARNING, true)
                            }
                            ThreadStatus::NeedsInput => {
                                widgets::status_dot(ui, theme::ACCENT_STRONG, false)
                            }
                            ThreadStatus::Idle => {
                                ui.add_space(8.0);
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(widgets::relative_time(thread.updated_at, now))
                                    .font(theme::body(11.5))
                                    .color(theme::TEXT_FAINT),
                            );
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let color = if selected {
                                    theme::TEXT_STRONG
                                } else if thread.archived_at.is_some() {
                                    theme::TEXT_FAINT
                                } else {
                                    theme::TEXT_MUTED
                                };
                                widgets::truncated(
                                    ui,
                                    RichText::new(&thread.title)
                                        .font(theme::body(13.0))
                                        .color(color),
                                );
                            });
                        });
                    });
                    if response.clicked() {
                        commands.extend(model.select_thread(thread.id.clone()));
                    }
                }
                if threads.is_empty() {
                    ui.horizontal(|ui| {
                        ui.add_space(43.0);
                        ui.label(
                            RichText::new("No threads yet")
                                .font(theme::body(12.0))
                                .color(theme::TEXT_FAINT),
                        );
                    });
                    ui.add_space(4.0);
                }
                ui.add_space(6.0);
            }
        });

    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 8.0;
            let (color, label) = match model.connection {
                ConnectionState::Connected => (theme::SUCCESS, "Connected"),
                ConnectionState::Connecting => (theme::WARNING, "Connecting…"),
                ConnectionState::Disconnected => (theme::DANGER, "Disconnected"),
            };
            widgets::status_dot(ui, color, false);
            ui.label(
                RichText::new(label)
                    .font(theme::body(12.0))
                    .color(theme::TEXT_MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let archived = model
                    .threads
                    .iter()
                    .filter(|thread| thread.archived_at.is_some())
                    .count();
                if archived > 0 {
                    let label = if view.show_archived {
                        "Hide archived".to_owned()
                    } else {
                        format!("Archived ({archived})")
                    };
                    let response = ui.add(
                        egui::Label::new(
                            RichText::new(label)
                                .font(theme::body(12.0))
                                .color(theme::TEXT_FAINT),
                        )
                        .sense(Sense::click()),
                    );
                    if response.clicked() {
                        view.show_archived = !view.show_archived;
                    }
                }
            });
        });
        if widgets::button(ui, ButtonKind::Ghost, Some(Icon::Sliders), "Custom models").clicked() {
            action = Some(SidebarAction::CustomModels);
        }
    });
    action
}

fn project_form(
    ui: &mut Ui,
    form: &mut ProjectForm,
    connection: &ConnectionState,
) -> (bool, Option<SidebarAction>) {
    let pending = form.pending.is_some();
    let connected = *connection == ConnectionState::Connected;
    let escape = !pending
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    if escape {
        return (true, None);
    }

    Frame::new()
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            let close = ui
                .horizontal(|ui| {
                    widgets::icon(ui, Icon::Folder, widgets::ICON_INLINE, theme::ACCENT_STRONG);
                    ui.label(
                        RichText::new("Add a project")
                            .font(theme::semibold(14.0))
                            .color(theme::TEXT_STRONG),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(!pending, |ui| {
                            widgets::icon_button(ui, Icon::Cross, 24.0, "Close add project")
                        })
                        .inner
                        .clicked()
                    })
                    .inner
                })
                .inner;
            ui.add_space(2.0);
            let label = ui.label(
                RichText::new("Folder path")
                    .font(theme::medium(12.0))
                    .color(theme::TEXT),
            );
            let path = ui
                .add_enabled(
                    !pending,
                    egui::TextEdit::singleline(&mut form.path)
                        .hint_text(RichText::new("/path/to/project").color(theme::TEXT_MUTED))
                        .font(theme::mono(12.0))
                        .background_color(theme::CODE)
                        .margin(Margin::symmetric(9, 7))
                        .desired_width(f32::INFINITY)
                        .return_key(None),
                )
                .labelled_by(label.id);
            if std::mem::take(&mut form.focus) {
                path.request_focus();
            }
            if path.changed() {
                form.error = None;
            }

            let (message, color) = if pending {
                ("Adding project…", theme::TEXT_MUTED)
            } else if let Some(error) = &form.error {
                (error.as_str(), theme::DANGER)
            } else if !connected {
                ("Connect to Meridian to add a project.", theme::TEXT_MUTED)
            } else {
                ("Browse for a folder or paste its path.", theme::TEXT_MUTED)
            };
            ui.add(
                egui::Label::new(RichText::new(message).font(theme::body(11.5)).color(color))
                    .wrap(),
            );
            ui.add_space(3.0);
            let can_submit = connected && !pending && !form.path.trim().is_empty();
            let enter = can_submit
                && path.has_focus()
                && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
            let action = ui
                .horizontal(|ui| {
                    let browse = ui
                        .add_enabled_ui(!pending, |ui| {
                            widgets::button(ui, ButtonKind::Secondary, None, "Browse…")
                        })
                        .inner;
                    let submit = ui
                        .with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_enabled_ui(can_submit, |ui| {
                                widgets::button(ui, ButtonKind::Primary, None, "Add project")
                            })
                            .inner
                        })
                        .inner;
                    if submit.clicked() || enter {
                        Some(SidebarAction::AddProject)
                    } else if browse.clicked() {
                        Some(SidebarAction::BrowseForProject)
                    } else {
                        None
                    }
                })
                .inner;
            (close, action)
        })
        .inner
}

fn shortcut_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘N"
    } else {
        "Ctrl N"
    }
}
