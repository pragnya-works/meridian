mod rows;
#[cfg(test)]
mod tests;

use crate::client::ClientCommand;
use crate::model::{AppModel, ConnectionState, ThreadStatus};
use crate::shell::ViewState;
use crate::widgets::{self, Icon, ROW_INSET};
use crate::{pickers, theme};
use chrono::{DateTime, Utc};
use egui::{Align, Align2, Layout, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2};
use meridian_core::domain::Thread;
use meridian_core::ids::ProjectId;
use rows::{
    brand, footer_row, leading_slot, new_thread_button, note, trailing_button, trailing_text,
};

pub(crate) fn deletion_notice(thread: &Thread, now: DateTime<Utc>) -> Option<String> {
    let hours = (thread.deletes_at()? - now).num_hours();
    let when = match (hours + 23) / 24 {
        ..=0 => "Due for automatic deletion".to_owned(),
        1 => "Deleted automatically within a day".to_owned(),
        days => format!("Deleted automatically in {days} days"),
    };
    let kept = if managed_branch(thread).is_some() {
        " A worktree with uncommitted changes keeps the thread until you delete it."
    } else {
        ""
    };
    Some(format!("{when}. Unarchive to keep it.{kept}"))
}

pub(crate) fn managed_branch(thread: &Thread) -> Option<&str> {
    thread.branch.as_deref().filter(|branch| {
        thread.worktree_path.is_some()
            && branch
                .strip_prefix("meridian/")
                .is_some_and(|id| id == thread.id.as_str())
    })
}

pub enum SidebarAction {
    NewThread(Option<ProjectId>),
    DeleteProject(ProjectId),
    AddProject,
    CustomModels,
    Settings,
    Search,
}

const ROW: f32 = 32.0;
const GLYPH: f32 = widgets::ICON_INLINE;
const GLYPH_GAP: f32 = 8.0;
const LABEL_X: f32 = ROW_INSET + GLYPH + GLYPH_GAP;
const BRAND: f32 = 28.0;
const CAPTION: f32 = 24.0;
const ACTION: f32 = 24.0;
const ACTION_GAP: f32 = 4.0;
const GROUP_GAP: f32 = 8.0;
const FOOTER_GAP: f32 = 8.0;
const FOOTER_ROWS: f32 = 3.0;

pub fn show(
    ui: &mut Ui,
    model: &mut AppModel,
    view: &mut ViewState,
    commands: &mut Vec<ClientCommand>,
    now: DateTime<Utc>,
    top_inset: f32,
) -> Option<SidebarAction> {
    let mut action = None;
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let bleed = ui.clip_rect().x_range();

    let top = crate::chrome::drag_region(ui, top_inset.max(8.0) + 4.0 + BRAND);
    let lead = crate::chrome::brand_lead(top_inset);
    brand(
        ui,
        Rect::from_x_y_ranges(
            top.left() + lead..=top.right(),
            top.bottom() - BRAND..=top.bottom(),
        ),
    );
    ui.add_space(8.0);
    if new_thread_button(ui).clicked() {
        action = Some(SidebarAction::NewThread(model.selected_project.clone()));
    }
    ui.add_space(20.0);

    let (header, _) = ui.allocate_exact_size(vec2(ui.available_width(), CAPTION), Sense::hover());
    ui.painter().text(
        pos2(header.left() + ROW_INSET, header.center().y),
        Align2::LEFT_CENTER,
        "Projects",
        theme::medium(12.0),
        theme::text_faint(),
    );
    let edge = header.right() - ROW_INSET;
    let add = trailing_button(
        ui,
        edge,
        header.center().y,
        0,
        true,
        Icon::Plus,
        view.adds.is_open_from_sidebar(),
        "Add",
        "Add a project folder",
    );
    view.adds.anchor = Some(add.rect);
    view.adds.sidebar = Some(ui.clip_rect());
    if add.clicked() {
        action = Some(SidebarAction::AddProject);
    }
    let archived = model
        .threads
        .iter()
        .filter(|thread| thread.archived_at.is_some())
        .count();
    if archived > 0 {
        let (label, tooltip) = if view.show_archived {
            ("Hide archived threads", "Hide archived threads".to_owned())
        } else {
            (
                "Show archived threads",
                format!("Show archived ({archived})"),
            )
        };
        let toggle = trailing_button(
            ui,
            edge,
            header.center().y,
            1,
            true,
            Icon::Archive,
            view.show_archived,
            label,
            &tooltip,
        );
        if toggle.clicked() {
            view.show_archived = !view.show_archived;
        }
    }
    ui.add_space(4.0);

    let connected = model.connection == ConnectionState::Connected;
    let rows = FOOTER_ROWS + if connected { 0.0 } else { 1.0 };
    let footer = FOOTER_GAP + ROW * rows;
    let content = ui.available_rect_before_wrap();
    let height = (content.height() - footer).max(0.0);
    let area = Rect::from_min_max(content.min, pos2(bleed.max, content.top() + height));
    ui.advance_cursor_after_rect(Rect::from_min_size(
        content.min,
        vec2(content.width(), height),
    ));
    let mut list_ui = ui.new_child(UiBuilder::new().max_rect(area));
    let list = egui::ScrollArea::vertical()
        .id_salt("sidebar-list")
        .auto_shrink([false, false])
        .show(&mut list_ui, |ui| {
            ui.set_max_width(content.width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            if model.projects.is_empty() && !view.adds.has_pending() && connected {
                note(ui, ROW_INSET, "No projects yet");
            }
            let projects = model.projects.clone();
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
                let (response, actions) =
                    widgets::row(ui, selected_project, ROW, &project.title, |ui, hovered| {
                        let slot = leading_slot(ui);
                        if hovered {
                            let caret = if collapsed {
                                Icon::ChevronRight
                            } else {
                                Icon::ChevronDown
                            };
                            widgets::paint_icon(
                                ui,
                                Rect::from_center_size(
                                    slot.center(),
                                    Vec2::splat(widgets::ICON_INDICATOR),
                                ),
                                caret,
                                theme::text_muted(),
                            );
                        } else {
                            widgets::paint_icon(ui, slot, Icon::Folder, theme::text_muted());
                        }
                        let row = ui.max_rect();
                        let actions = hovered.then(|| {
                            let new_thread = trailing_button(
                                ui,
                                row.right(),
                                row.center().y,
                                1,
                                true,
                                Icon::Pencil,
                                false,
                                &format!("New thread in {}", project.title),
                                "New thread in this project",
                            );
                            let delete = trailing_button(
                                ui,
                                row.right(),
                                row.center().y,
                                0,
                                true,
                                Icon::Trash,
                                false,
                                &format!("Delete project {}", project.title),
                                "Delete project",
                            );
                            (new_thread, delete)
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if hovered {
                                ui.add_space(GLYPH / 2.0 + ACTION / 2.0 + ACTION + ACTION_GAP);
                            } else if collapsed && !threads.is_empty() {
                                trailing_text(ui, &threads.len().to_string());
                            }
                            ui.add_space(8.0);
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let color = if selected_project || hovered {
                                    theme::text_strong()
                                } else {
                                    theme::text()
                                };
                                widgets::truncated(
                                    ui,
                                    RichText::new(&project.title)
                                        .font(theme::medium(13.0))
                                        .color(color),
                                );
                            });
                        });
                        actions
                    });
                let (new_thread, delete) = actions.unzip();
                if new_thread.is_some_and(|button| button.clicked()) {
                    action = Some(SidebarAction::NewThread(Some(project.id.clone())));
                } else if delete.is_some_and(|button| button.clicked()) {
                    action = Some(SidebarAction::DeleteProject(project.id.clone()));
                } else if response.clicked() {
                    if (model.selected_project.as_ref() == Some(&project.id) || collapsed)
                        && !view.collapsed_projects.remove(&project.id)
                    {
                        view.collapsed_projects.insert(project.id.clone());
                    }
                    model.select_project(project.id.clone());
                }
                if !collapsed {
                    for thread in &threads {
                        let selected = model.selected_thread.as_ref() == Some(&thread.id);
                        let status = model.thread_status(&thread.id);
                        let archived = thread.archived_at.is_some();
                        let (response, _) =
                            widgets::row(ui, selected, ROW, &thread.title, |ui, hovered| {
                                let slot = leading_slot(ui);
                                match status {
                                    ThreadStatus::Working if thread.queue_paused => {
                                        widgets::paint_status_dot(
                                            ui,
                                            slot.center(),
                                            theme::warning(),
                                            false,
                                        );
                                    }
                                    ThreadStatus::Working => widgets::paint_spinner(
                                        ui,
                                        Rect::from_center_size(slot.center(), Vec2::splat(10.0)),
                                        theme::accent(),
                                    ),
                                    ThreadStatus::NeedsApproval => widgets::paint_status_dot(
                                        ui,
                                        slot.center(),
                                        theme::warning(),
                                        true,
                                    ),
                                    ThreadStatus::NeedsInput => widgets::paint_status_dot(
                                        ui,
                                        slot.center(),
                                        theme::accent_strong(),
                                        false,
                                    ),
                                    ThreadStatus::Idle if archived => widgets::paint_icon(
                                        ui,
                                        Rect::from_center_size(
                                            slot.center(),
                                            Vec2::splat(widgets::ICON_INDICATOR),
                                        ),
                                        Icon::Archive,
                                        theme::text_faint(),
                                    ),
                                    ThreadStatus::Idle if thread.forked_from.is_some() => {
                                        widgets::paint_icon(
                                            ui,
                                            Rect::from_center_size(
                                                slot.center(),
                                                Vec2::splat(widgets::ICON_INDICATOR),
                                            ),
                                            Icon::Fork,
                                            theme::text_faint(),
                                        );
                                    }
                                    ThreadStatus::Idle => {}
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    trailing_text(
                                        ui,
                                        &widgets::relative_time(thread.updated_at, now),
                                    );
                                    ui.add_space(6.0);
                                    pickers::agent_badge(ui, model, thread);
                                    ui.add_space(6.0);
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        let color = if selected {
                                            theme::text_strong()
                                        } else if archived {
                                            theme::text_faint()
                                        } else if hovered {
                                            theme::text()
                                        } else {
                                            theme::text_muted()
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
                        let origin = thread.forked_from.as_ref();
                        let origin = origin
                            .map(|origin| format!("Branched from {}", model.origin_title(origin)));
                        let notices = [origin, deletion_notice(thread, now)];
                        let notices = notices.into_iter().flatten().collect::<Vec<_>>();
                        let response = if notices.is_empty() {
                            response
                        } else {
                            response.on_hover_text(notices.join("\n"))
                        };
                        if response.clicked() {
                            commands.extend(model.select_thread(thread.id.clone()));
                        }
                    }
                    if threads.is_empty() {
                        note(ui, LABEL_X, "No threads yet");
                    }
                }
                ui.add_space(GROUP_GAP);
            }
            view.adds.pending_rows(ui);
        });
    let viewport = list.inner_rect;
    let stroke = Stroke::new(1.0, theme::border());
    if list.state.clamped_offset().y > 0.5 {
        ui.painter().hline(bleed, viewport.top() - 0.5, stroke);
    }
    if list.state.clamped_offset().y + viewport.height() < list.content_size.y - 0.5 {
        ui.painter().hline(bleed, viewport.bottom() + 0.5, stroke);
    }

    ui.add_space(FOOTER_GAP);
    if !connected {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let slot = Rect::from_min_size(
            pos2(rect.left() + ROW_INSET, rect.center().y - GLYPH / 2.0),
            Vec2::splat(GLYPH),
        );
        let label = if model.connection == ConnectionState::Connecting {
            widgets::paint_spinner(
                ui,
                Rect::from_center_size(slot.center(), Vec2::splat(10.0)),
                theme::text_faint(),
            );
            "Connecting…"
        } else {
            widgets::paint_status_dot(ui, slot.center(), theme::danger(), false);
            "Disconnected"
        };
        ui.painter().text(
            pos2(rect.left() + LABEL_X, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            theme::body(13.0),
            theme::text_muted(),
        );
    }
    let search = footer_row(ui, Icon::Search, "Search");
    if search.clicked() {
        action = Some(SidebarAction::Search);
    }
    let keys = if cfg!(target_os = "macos") {
        "⌘K"
    } else {
        "Ctrl K"
    };
    search.on_hover_ui(|ui| widgets::shortcut_tooltip(ui, "Search", &[keys]));
    if footer_row(ui, Icon::Sliders, "Custom models").clicked() {
        action = Some(SidebarAction::CustomModels);
    }
    let settings = footer_row(ui, Icon::Gear, "Settings");
    if settings.clicked() {
        action = Some(SidebarAction::Settings);
    }
    let keys = if cfg!(target_os = "macos") {
        "⌘,"
    } else {
        "Ctrl ,"
    };
    settings.on_hover_ui(|ui| widgets::shortcut_tooltip(ui, "Settings", &[keys]));
    action
}
