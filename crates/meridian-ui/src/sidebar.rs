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
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.x = 8.0;
        widgets::logomark(ui, 18.0);
        ui.label(
            RichText::new("Meridian")
                .font(theme::medium(15.0))
                .color(theme::TEXT_STRONG),
        );
    });
    ui.add_space(16.0);

    if new_thread_button(ui).clicked() {
        action = Some(SidebarAction::NewThread(model.selected_project.clone()));
    }
    ui.add_space(24.0);

    let add = ui
        .horizontal(|ui| {
            ui.set_height(24.0);
            ui.add_space(8.0);
            widgets::caption(ui, "Projects");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(view.add_project.is_none(), |ui| {
                    widgets::icon_button(ui, Icon::Plus, 24.0, "Add")
                        .on_hover_text("Add a project folder")
                })
                .inner
            })
            .inner
        })
        .inner;
    ui.add_space(4.0);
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

    let footer_height = 84.0;
    let list_height = (ui.available_height() - footer_height).max(0.0);
    egui::ScrollArea::vertical()
        .id_salt("sidebar-list")
        .max_height(list_height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let projects = model.projects.clone();
            if projects.is_empty()
                && view.add_project.is_none()
                && model.connection == ConnectionState::Connected
            {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("No projects yet")
                            .font(theme::body(13.0))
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
                let (response, _) = widgets::row(ui, selected_project, ROW, &project.title, |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let caret = if collapsed {
                        Icon::ChevronRight
                    } else {
                        Icon::ChevronDown
                    };
                    widgets::icon(ui, caret, widgets::ICON_INDICATOR, theme::TEXT_FAINT);
                    ui.add_space(GLYPH_GAP);
                    widgets::icon(ui, Icon::Folder, widgets::ICON_INLINE, theme::TEXT_MUTED);
                    ui.add_space(GLYPH_GAP);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !threads.is_empty() {
                            ui.label(
                                RichText::new(threads.len().to_string())
                                    .font(theme::mono(11.5))
                                    .color(theme::TEXT_FAINT),
                            );
                        }
                        ui.add_space(8.0);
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
                    ui.add_space(4.0);
                    continue;
                }
                for thread in &threads {
                    let selected = model.selected_thread.as_ref() == Some(&thread.id);
                    let status = model.thread_status(&thread.id);
                    let (response, _) = widgets::row(ui, selected, ROW, &thread.title, |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        // The status dot sits in the folder column so titles
                        // align with the project name above them.
                        ui.add_space(widgets::ICON_INDICATOR + GLYPH_GAP);
                        let (slot, _) = ui.allocate_exact_size(
                            egui::Vec2::splat(widgets::ICON_INLINE),
                            Sense::hover(),
                        );
                        let mut dot = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(egui::Rect::from_center_size(
                                    slot.center(),
                                    egui::Vec2::splat(8.0),
                                ))
                                .layout(Layout::left_to_right(Align::Center)),
                        );
                        match status {
                            ThreadStatus::Working if thread.queue_paused => {
                                widgets::status_dot(&mut dot, theme::WARNING, false);
                            }
                            ThreadStatus::Working => {
                                widgets::status_dot(&mut dot, theme::ACCENT, true)
                            }
                            ThreadStatus::NeedsApproval => {
                                widgets::status_dot(&mut dot, theme::WARNING, true)
                            }
                            ThreadStatus::NeedsInput => {
                                widgets::status_dot(&mut dot, theme::ACCENT_STRONG, false)
                            }
                            ThreadStatus::Idle => {}
                        }
                        ui.add_space(GLYPH_GAP);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(widgets::relative_time(thread.updated_at, now))
                                    .font(theme::mono(11.5))
                                    .color(theme::TEXT_FAINT),
                            );
                            ui.add_space(8.0);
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
                        ui.set_height(ROW);
                        ui.add_space(THREAD_INDENT);
                        ui.label(
                            RichText::new("No threads yet")
                                .font(theme::body(12.5))
                                .color(theme::TEXT_FAINT),
                        );
                    });
                }
                ui.add_space(8.0);
            }
        });

    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        ui.horizontal(|ui| {
            ui.set_height(24.0);
            ui.add_space(8.0);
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
                    .color(theme::TEXT_FAINT),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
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
                    if response.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if response.clicked() {
                        view.show_archived = !view.show_archived;
                    }
                }
            });
        });
        ui.add_space(4.0);
        let (response, _) = widgets::row(ui, false, ROW, "Custom models", |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(widgets::ICON_INDICATOR + GLYPH_GAP);
            widgets::icon(ui, Icon::Sliders, widgets::ICON_INLINE, theme::TEXT_MUTED);
            ui.add_space(GLYPH_GAP);
            ui.label(
                RichText::new("Custom models")
                    .font(theme::body(13.0))
                    .color(theme::TEXT_MUTED),
            );
        });
        if response.clicked() {
            action = Some(SidebarAction::CustomModels);
        }
        let rule = ui.available_rect_before_wrap();
        ui.add_space(8.0);
        ui.painter().hline(
            rule.x_range(),
            rule.bottom() - 4.0,
            Stroke::new(1.0, theme::BORDER),
        );
    });
    action
}

const ROW: f32 = 32.0;
const GLYPH_GAP: f32 = 8.0;
/// Where thread titles start: past the caret and folder columns.
const THREAD_INDENT: f32 =
    8.0 + widgets::ICON_INDICATOR + GLYPH_GAP + widgets::ICON_INLINE + GLYPH_GAP;

fn new_thread_button(ui: &mut Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "New thread")
    });
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS),
        theme::SURFACE.lerp_to_gamma(theme::RAISED, hover),
        Stroke::new(1.0_f32, theme::BORDER),
        egui::StrokeKind::Inside,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS),
            Stroke::new(1.0, theme::ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    let icon_x = rect.left() + 8.0 + widgets::ICON_INDICATOR + GLYPH_GAP;
    widgets::paint_icon(
        ui,
        egui::Rect::from_min_size(
            egui::pos2(icon_x, rect.center().y - widgets::ICON_INLINE / 2.0),
            egui::Vec2::splat(widgets::ICON_INLINE),
        ),
        Icon::Compose,
        theme::TEXT,
    );
    ui.painter().text(
        egui::pos2(icon_x + widgets::ICON_INLINE + GLYPH_GAP, rect.center().y),
        egui::Align2::LEFT_CENTER,
        "New thread",
        theme::medium(13.0),
        theme::TEXT_STRONG,
    );
    let keys = ui.painter().layout_no_wrap(
        shortcut_label().to_owned(),
        theme::medium(11.0),
        theme::TEXT_MUTED,
    );
    let cap = egui::Rect::from_min_size(
        egui::pos2(
            rect.right() - 8.0 - (keys.size().x + 10.0).max(18.0),
            rect.center().y - 9.0,
        ),
        vec2((keys.size().x + 10.0).max(18.0), 18.0),
    );
    widgets::paint_keycap(ui, cap, keys);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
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
