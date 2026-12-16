//! Left navigation: projects, their threads with live status, and the
//! connection footer.
//!
//! Every row shares one grid: a glyph column at the row inset, labels past
//! it, and trailing text and actions that end on the same right edge.

use crate::client::ClientCommand;
use crate::emoji::cluster::{Editable, Field};
use crate::model::{AppModel, ConnectionState, ThreadStatus};
use crate::pickers;
use crate::shell::ViewState;
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon, ROW_INSET};
use chrono::{DateTime, Utc};
use egui::{
    Align, Align2, CornerRadius, Frame, Key, Layout, Margin, Modifiers, Rect, RichText, Sense,
    Stroke, Ui, UiBuilder, Vec2, pos2, vec2,
};
use meridian_core::domain::Thread;
use meridian_core::ids::ProjectId;

/// When an archived thread is deleted automatically, for its tooltips.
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

/// The branch of the worktree Meridian created for the thread, which it
/// removes on delete. A worktree the user chose is never touched.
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
    /// Asks to confirm deleting the project and every thread in it.
    DeleteProject(ProjectId),
    AddProject,
    BrowseForProject,
    CustomModels,
    Settings,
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

const ROW: f32 = 32.0;
const GLYPH: f32 = widgets::ICON_INLINE;
const GLYPH_GAP: f32 = 8.0;
/// Where labels start, measured from a row's outer edge.
const LABEL_X: f32 = ROW_INSET + GLYPH + GLYPH_GAP;
const BRAND: f32 = 28.0;
const CAPTION: f32 = 24.0;
const ACTION: f32 = 24.0;
const ACTION_GAP: f32 = 4.0;
const GROUP_GAP: f32 = 8.0;
const FOOTER_GAP: f32 = 8.0;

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
        view.add_project.is_none(),
        Icon::Plus,
        false,
        "Add",
        "Add a project folder",
    );
    if add.clicked() {
        view.add_project = Some(ProjectForm::default());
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

    let connected = model.connection == ConnectionState::Connected;
    let footer = FOOTER_GAP + ROW * if connected { 2.0 } else { 3.0 };
    // The list reaches into the panel's right margin so its floating
    // scrollbar sits in that gutter instead of over the timestamps.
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
            if model.projects.is_empty() && view.add_project.is_none() && connected {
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
                        let response = match deletion_notice(thread, now) {
                            Some(notice) => response.on_hover_text(notice),
                            None => response,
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
        });
    // Hairlines appear only when the list actually runs under its neighbours.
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

/// A quiet navigation row pinned under the project list.
fn footer_row(ui: &mut Ui, icon: Icon, label: &str) -> egui::Response {
    widgets::row(ui, false, ROW, label, |ui, hovered| {
        let slot = leading_slot(ui);
        let color = if hovered {
            theme::text()
        } else {
            theme::text_muted()
        };
        widgets::paint_icon(ui, slot, icon, color);
        ui.label(RichText::new(label).font(theme::body(13.0)).color(color));
    })
    .0
}

fn brand(ui: &Ui, rect: Rect) {
    let mark = Rect::from_center_size(
        pos2(rect.left() + ROW_INSET + GLYPH / 2.0, rect.center().y),
        Vec2::splat(16.0),
    );
    widgets::paint_logomark(ui, mark);
    ui.painter().text(
        pos2(rect.left() + LABEL_X, rect.center().y),
        Align2::LEFT_CENTER,
        "Meridian",
        theme::medium(14.0),
        theme::text_strong(),
    );
}

/// Reserves the glyph column of a row and returns it for painting.
fn leading_slot(ui: &mut Ui) -> Rect {
    let (slot, _) = ui.allocate_exact_size(Vec2::splat(GLYPH), Sense::hover());
    ui.add_space(GLYPH_GAP);
    slot
}

fn trailing_text(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::body(12.0))
            .color(theme::text_faint()),
    );
}

/// Quiet line in the label column, for empty lists.
fn note(ui: &mut Ui, x: f32, text: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + x, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        theme::body(13.0),
        theme::text_faint(),
    );
}

/// An icon button whose glyph ends on `edge`, the trailing text edge of a
/// row. `slot` counts buttons leftward from that edge. The button floats
/// over the row so it never moves the surrounding layout.
#[expect(
    clippy::too_many_arguments,
    reason = "the trailing row action needs its geometry, state, icon, and accessible labels as independent inputs"
)]
fn trailing_button(
    ui: &mut Ui,
    edge: f32,
    y: f32,
    slot: usize,
    enabled: bool,
    icon: Icon,
    on: bool,
    label: &str,
    tooltip: &str,
) -> egui::Response {
    let center = pos2(edge - GLYPH / 2.0 - slot as f32 * (ACTION + ACTION_GAP), y);
    let mut child = ui
        .new_child(UiBuilder::new().max_rect(Rect::from_center_size(center, Vec2::splat(ACTION))));
    if !enabled {
        child.disable();
    }
    widgets::icon_button_with(&mut child, icon, ACTION, on, label, Some(tooltip))
}

fn new_thread_button(ui: &mut Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "New thread")
    });
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    let radius = CornerRadius::same(theme::RADIUS);
    ui.painter().rect(
        rect,
        radius,
        theme::surface().lerp_to_gamma(theme::raised(), hover),
        Stroke::new(
            1.0,
            theme::border().lerp_to_gamma(theme::border_strong(), hover),
        ),
        egui::StrokeKind::Inside,
    );
    // The same top highlight as secondary buttons: depth without a glow.
    ui.painter().hline(
        rect.x_range().shrink(6.0),
        rect.top() + 1.5,
        Stroke::new(1.0, egui::Color32::from_white_alpha(8)),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    widgets::paint_icon(
        ui,
        Rect::from_min_size(
            pos2(rect.left() + ROW_INSET, rect.center().y - GLYPH / 2.0),
            Vec2::splat(GLYPH),
        ),
        Icon::Pencil,
        theme::text_strong(),
    );
    ui.painter().text(
        pos2(rect.left() + LABEL_X, rect.center().y),
        Align2::LEFT_CENTER,
        "New thread",
        theme::medium(13.0),
        theme::text_strong(),
    );
    let keys = shortcut_label();
    let size = widgets::keycap_size(ui, keys);
    let cap = Rect::from_min_size(
        pos2(
            rect.right() - ROW_INSET - size.x,
            rect.center().y - size.y / 2.0,
        ),
        size,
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
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let (title, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), ACTION), Sense::hover());
            ui.painter().text(
                pos2(title.left(), title.center().y),
                Align2::LEFT_CENTER,
                "Add a project",
                theme::medium(13.0),
                theme::text_strong(),
            );
            let close = trailing_button(
                ui,
                title.right(),
                title.center().y,
                0,
                !pending,
                Icon::Cross,
                false,
                "Close add project",
                "Close",
            )
            .clicked();
            ui.add_space(12.0);
            let label = ui.label(
                RichText::new("Folder path")
                    .font(theme::medium(12.0))
                    .color(theme::text_muted()),
            );
            ui.add_space(6.0);
            let path = ui
                .add_enabled(
                    !pending,
                    Field(
                        egui::TextEdit::singleline(&mut Editable(&mut form.path))
                            .hint_text(RichText::new("/path/to/project").color(theme::text_faint()))
                            .font(theme::mono(12.0))
                            .background_color(theme::code())
                            .margin(Margin::symmetric(10, 8))
                            .desired_width(f32::INFINITY)
                            .return_key(None),
                    ),
                )
                .labelled_by(label.id);
            if std::mem::take(&mut form.focus) {
                path.request_focus();
            }
            if path.changed() {
                form.error = None;
            }

            let (message, color) = if pending {
                ("Adding project…", theme::text_muted())
            } else if let Some(error) = &form.error {
                (error.as_str(), theme::danger())
            } else if !connected {
                ("Connect to Meridian to add a project.", theme::text_muted())
            } else {
                (
                    "Browse for a folder or paste its path.",
                    theme::text_faint(),
                )
            };
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(RichText::new(message).font(theme::body(12.0)).color(color))
                    .wrap(),
            );
            ui.add_space(12.0);
            let can_submit = connected && !pending && !form.path.trim().is_empty();
            let enter = can_submit
                && path.has_focus()
                && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
            let (submit, browse) = ui
                .allocate_ui_with_layout(
                    vec2(ui.available_width(), widgets::BUTTON_HEIGHT),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let submit = ui
                            .add_enabled_ui(can_submit, |ui| {
                                widgets::button(ui, ButtonKind::Primary, None, "Add project")
                            })
                            .inner;
                        ui.add_space(8.0);
                        let browse = ui
                            .add_enabled_ui(!pending, |ui| {
                                widgets::button(ui, ButtonKind::Secondary, None, "Browse…")
                            })
                            .inner;
                        (submit, browse)
                    },
                )
                .inner;
            let action = if submit.clicked() || enter {
                Some(SidebarAction::AddProject)
            } else if browse.clicked() {
                Some(SidebarAction::BrowseForProject)
            } else {
                None
            };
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
    use meridian_core::ids::ThreadId;

    fn archived(days_ago: i64, worktree: bool) -> (Thread, DateTime<Utc>) {
        let now = Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap();
        let id = ThreadId::new();
        let thread = Thread {
            branch: worktree.then(|| format!("meridian/{id}")),
            worktree_path: worktree.then(|| "/data/worktrees/thread".to_owned()),
            id,
            project_id: ProjectId::new(),
            title: "Old".to_owned(),
            title_state: Default::default(),
            model_selection: ModelSelection {
                provider_instance_id: "replay".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::Auto,
            interaction_mode: InteractionMode::Default,
            worktree_isolation: worktree,
            queue_paused: false,
            created_at: now,
            updated_at: now,
            archived_at: Some(now - chrono::TimeDelta::days(days_ago)),
            settled_at: None,
            context_usage: None,
            last_provider_instance_id: None,
            agent_session: None,
        };
        (thread, now)
    }

    #[test]
    fn deletion_notice_counts_down_and_mentions_kept_worktrees() {
        let (thread, now) = archived(3, false);
        assert_eq!(
            deletion_notice(&thread, now).as_deref(),
            Some("Deleted automatically in 27 days. Unarchive to keep it.")
        );
        let (thread, now) = archived(29, false);
        assert!(
            deletion_notice(&thread, now)
                .unwrap()
                .contains("within a day")
        );
        let (thread, now) = archived(45, true);
        let notice = deletion_notice(&thread, now).unwrap();
        assert!(
            notice.starts_with("Due for automatic deletion."),
            "{notice}"
        );
        assert!(
            notice.contains("uncommitted changes keeps the thread"),
            "{notice}"
        );

        let (mut thread, now) = archived(1, true);
        assert!(managed_branch(&thread).is_some());
        thread.branch = Some("feature/mine".to_owned());
        assert_eq!(
            managed_branch(&thread),
            None,
            "a user's checkout is not managed"
        );
        thread.archived_at = None;
        assert_eq!(deletion_notice(&thread, now), None);
    }
}
