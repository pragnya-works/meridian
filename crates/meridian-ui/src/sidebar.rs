//! Left navigation: projects, their threads with live status, and the
//! connection footer.

use crate::client::ClientCommand;
use crate::model::{AppModel, ConnectionState, ThreadStatus};
use crate::shell::ViewState;
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use chrono::{DateTime, Utc};
use egui::{Align, CornerRadius, Layout, RichText, Sense, Stroke, Ui, vec2};
use meridian_core::ids::ProjectId;

pub enum SidebarAction {
    NewThread(Option<ProjectId>),
    AddProject(String),
    BrowseForProject,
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
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), "New thread")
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
            egui::Vec2::splat(13.0),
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

    ui.horizontal(|ui| {
        ui.add_space(6.0);
        widgets::caption(ui, "Projects");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Plus, 22.0, "Add project").clicked() {
                view.add_project = Some(view.add_project.take().unwrap_or_default());
            }
        });
    });
    ui.add_space(4.0);

    if let Some(form) = &mut view.add_project {
        let mut close = false;
        egui::Frame::new()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .corner_radius(CornerRadius::same(theme::RADIUS))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut form.path)
                        .hint_text("/path/to/project")
                        .font(theme::mono(12.0))
                        .desired_width(f32::INFINITY),
                );
                if form.focus {
                    response.request_focus();
                    form.focus = false;
                }
                let submit =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if widgets::button(ui, ButtonKind::Primary, None, "Add").clicked() || submit {
                        let path = form.path.trim().to_owned();
                        if !path.is_empty() {
                            action = Some(SidebarAction::AddProject(path));
                            close = true;
                        }
                    }
                    if widgets::button(ui, ButtonKind::Ghost, Some(Icon::Folder), "Browse")
                        .clicked()
                    {
                        action = Some(SidebarAction::BrowseForProject);
                        close = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button(ui, Icon::Cross, 22.0, "Cancel").clicked() {
                            close = true;
                        }
                    });
                });
            });
        if close {
            view.add_project = None;
        }
        ui.add_space(6.0);
    }

    let footer_height = 36.0;
    let list_height = (ui.available_height() - footer_height).max(0.0);
    egui::ScrollArea::vertical()
        .id_salt("sidebar-list")
        .max_height(list_height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            let projects = model.projects.clone();
            if projects.is_empty() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Add a folder to get started")
                            .font(theme::body(12.5))
                            .color(theme::TEXT_FAINT),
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
                            9.0,
                            theme::TEXT_FAINT,
                        );
                        widgets::icon(ui, Icon::Folder, 13.0, theme::TEXT_MUTED);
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
                            ThreadStatus::Working => widgets::status_dot(ui, theme::ACCENT, true),
                            ThreadStatus::NeedsApproval => {
                                widgets::status_dot(ui, theme::WARNING, true)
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
    });
    action
}

fn shortcut_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘N"
    } else {
        "Ctrl N"
    }
}
