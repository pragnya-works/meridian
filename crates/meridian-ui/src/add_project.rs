//! Adding a project: the popover the sidebar's add button opens, the rows
//! that stand in for projects the server has not confirmed yet, folders
//! dropped on the window, and the note that confirms an add.
//!
//! One field does everything. It completes typed paths from the server's
//! folder listing, offers recent repositories when empty, and adds on Enter.
//! The native folder panel is one row away, and picking there adds at once.

mod paint;
mod popover;

use crate::client::{ClientCommand, ClientUpdate};
use crate::model::{AppModel, ConnectionState};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align2, Context, CornerRadius, Frame, Id, Margin, Order, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2, pos2, vec2,
};
use meridian_core::ids::ProjectId;
use popover::{Popover, Problem};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) use paint::shortcut_button;

/// How long the confirmation note stays, and how long it takes to fade.
const NOTE_TIME: Duration = Duration::from_millis(3200);
const NOTE_FADE: f32 = 0.2;

/// Everything about adding projects that lives between frames.
#[derive(Default)]
pub(crate) struct ProjectAdds {
    popover: Option<Popover>,
    pending: Vec<PendingAdd>,
    note: Option<Note>,
    drop: Option<DropProbe>,
    /// The sidebar's add button as last drawn, which the popover hangs from.
    pub(crate) anchor: Option<Rect>,
    /// The sidebar's panel this frame; none while it is collapsed.
    pub(crate) sidebar: Option<Rect>,
}

/// A project sent to the server and not yet in its list.
struct PendingAdd {
    id: ProjectId,
    title: String,
    path: String,
}

struct Note {
    title: String,
    path: String,
    already: bool,
    until: Instant,
}

/// The folders being dragged over the window, read once per drag.
struct DropProbe {
    paths: Vec<PathBuf>,
    folders: bool,
    /// The one dragged folder's path as shown, `~` for the home directory.
    shown: Option<String>,
}

/// Where the popover opens from.
#[derive(Clone, Copy)]
pub(crate) enum Origin {
    /// The sidebar's add button.
    Sidebar,
    /// Below a button elsewhere, such as the welcome page's.
    Below(Rect),
}

/// What the user chose in the popover, for the shell to carry out.
pub(crate) enum Pick {
    /// Open the native folder panel.
    Browse,
    /// Add this folder, or select the project that already opens it.
    Folder(String),
}

/// How an add request ended before it reached the server.
pub(crate) enum Added {
    Sent,
    /// A project already opens the folder.
    Existing(ProjectId),
}
impl ProjectAdds {
    pub(crate) fn is_open(&self) -> bool {
        self.popover.is_some()
    }

    /// The popover hangs from the sidebar's add button, which shows it open.
    pub(crate) fn is_open_from_sidebar(&self) -> bool {
        self.popover
            .as_ref()
            .is_some_and(Popover::hangs_from_sidebar)
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Opens the popover with `query` typed, or closes it if it is open.
    pub(crate) fn toggle(
        &mut self,
        origin: Origin,
        model: &AppModel,
        motion: theme::Motion,
        outbox: &mut Vec<ClientCommand>,
    ) {
        if self.popover.take().is_none() {
            self.open(origin, String::new(), None, model, motion, outbox);
        }
    }

    fn open(
        &mut self,
        origin: Origin,
        query: String,
        problem: Option<Problem>,
        model: &AppModel,
        motion: theme::Motion,
        outbox: &mut Vec<ClientCommand>,
    ) {
        let mut popover = Popover::new(origin, query, problem, motion);
        popover.request(model, outbox);
        self.popover = Some(popover);
    }

    pub(crate) fn close(&mut self) {
        self.popover = None;
    }

    /// Sends `path` to the server as a new project, unless a project already
    /// opens it.
    pub(crate) fn add(
        &mut self,
        path: &Path,
        model: &AppModel,
        outbox: &mut Vec<ClientCommand>,
    ) -> Result<Added, String> {
        let Some(text) = path.to_str() else {
            return Err("This folder path contains unsupported characters.".into());
        };
        if model.connection != ConnectionState::Connected {
            return Err("Connect to Meridian to add a project.".into());
        }
        let home = std::env::home_dir();
        let shown = abbreviate(text, home.as_deref());
        if let Some(project) = model
            .projects
            .iter()
            .find(|project| Path::new(&project.workspace_root) == path)
        {
            self.note = Some(Note {
                title: project.title.clone(),
                path: shown,
                already: true,
                until: Instant::now() + NOTE_TIME,
            });
            return Ok(Added::Existing(project.id.clone()));
        }
        if self
            .pending
            .iter()
            .any(|pending| Path::new(&pending.path) == path)
        {
            return Ok(Added::Sent);
        }
        let title = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| text.to_owned());
        let project_id = ProjectId::new();
        outbox.push(ClientCommand::CreateProject {
            project_id: project_id.clone(),
            title: title.clone(),
            workspace_root: text.to_owned(),
        });
        self.pending.push(PendingAdd {
            id: project_id,
            title,
            path: text.to_owned(),
        });
        Ok(Added::Sent)
    }

    /// Takes the updates that belong to adding projects. Returns true when
    /// the update is fully handled here.
    pub(crate) fn observe(
        &mut self,
        update: &ClientUpdate,
        model: &mut AppModel,
        motion: theme::Motion,
        outbox: &mut Vec<ClientCommand>,
    ) -> bool {
        match update {
            ClientUpdate::Folders { query, result } => {
                if let Some(popover) = &mut self.popover {
                    popover.answer(query, result.clone(), model, outbox);
                }
                true
            }
            ClientUpdate::ProjectCreationFailed {
                project_id,
                message,
            } => {
                let Some(index) = self
                    .pending
                    .iter()
                    .position(|pending| &pending.id == project_id)
                else {
                    return false;
                };
                let failed = self.pending.remove(index);
                if self.popover.is_some() {
                    model.push_error(format!("Couldn’t add {}: {message}", failed.title));
                } else {
                    let home = std::env::home_dir();
                    self.open(
                        Origin::Sidebar,
                        abbreviate(&failed.path, home.as_deref()),
                        Some(Problem::Rejected(message.clone())),
                        model,
                        motion,
                        outbox,
                    );
                }
                true
            }
            ClientUpdate::Disconnected => {
                if let Some(popover) = &mut self.popover {
                    popover.disconnected();
                }
                if !self.pending.is_empty() {
                    self.pending.clear();
                    model.push_error(
                        "Connection lost before the project could be confirmed.".into(),
                    );
                }
                false
            }
            ClientUpdate::Connected => {
                if let Some(popover) = &mut self.popover {
                    popover.reconnected(outbox);
                }
                false
            }
            _ => false,
        }
    }

    /// Settles adds the server's project list now includes, and returns the
    /// last of them so it can be selected.
    pub(crate) fn confirm(&mut self, model: &AppModel) -> Option<ProjectId> {
        let mut confirmed = None;
        let home = std::env::home_dir();
        self.pending.retain(|pending| {
            if model.project(&pending.id).is_none() {
                return true;
            }
            confirmed = Some(pending.id.clone());
            false
        });
        let project = model.project(confirmed.as_ref()?)?;
        self.note = Some(Note {
            title: project.title.clone(),
            path: abbreviate(&project.workspace_root, home.as_deref()),
            already: false,
            until: Instant::now() + NOTE_TIME,
        });
        confirmed
    }

    /// Folders dropped on the window this frame. Files and mixed drops are
    /// left alone for the composer to attach.
    pub(crate) fn take_drop(&mut self, context: &Context, accept: bool) -> Vec<PathBuf> {
        let hovered = context.input(|input| {
            input
                .raw
                .hovered_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect::<Vec<_>>()
        });
        if hovered.is_empty() || !accept {
            // Nothing is offered as a drop target while a dialog covers it.
            self.drop = None;
        } else if self
            .drop
            .as_ref()
            .is_none_or(|probe| probe.paths != hovered)
        {
            // One metadata read per path when a drag enters, not per frame.
            let folders = hovered.iter().all(|path| path.is_dir());
            let home = std::env::home_dir();
            let shown = match hovered.as_slice() {
                [path] => Some(abbreviate(&path.to_string_lossy(), home.as_deref())),
                _ => None,
            };
            self.drop = Some(DropProbe {
                paths: hovered,
                folders,
                shown,
            });
        }
        if !accept {
            return vec![];
        }
        context.input_mut(|input| {
            let dropped = &input.raw.dropped_files;
            let folders = !dropped.is_empty() && dropped.iter().all(|file| file.path().is_dir());
            if !folders {
                return vec![];
            }
            std::mem::take(&mut input.raw.dropped_files)
                .into_iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        })
    }

    /// Stand-in rows for projects the server has not confirmed yet.
    pub(crate) fn pending_rows(&self, ui: &mut Ui) {
        for pending in &self.pending {
            paint::pending_row(ui, &pending.title);
        }
    }

    /// Draws the popover, the drop target and the confirmation note.
    pub(crate) fn show(
        &mut self,
        context: &Context,
        model: &AppModel,
        outbox: &mut Vec<ClientCommand>,
    ) -> Option<Pick> {
        self.paint_drop(context);
        self.paint_note(context);
        let anchor = self.anchor;
        let popover = self.popover.as_mut()?;
        let (pick, close) = popover.show(context, anchor, model, outbox);
        if close || pick.is_some() {
            self.popover = None;
        }
        pick
    }

    fn paint_drop(&self, context: &Context) {
        let Some(probe) = self.drop.as_ref().filter(|probe| probe.folders) else {
            return;
        };
        let target = self.sidebar.unwrap_or_else(|| context.content_rect());
        let rect = target.shrink(6.0);
        egui::Area::new(Id::unique("folder-drop"))
            .order(Order::Foreground)
            .fixed_pos(rect.min)
            .interactable(false)
            .fade_in(false)
            .show(context, |ui| {
                ui.allocate_exact_size(rect.size(), Sense::hover());
                let radius = CornerRadius::same(theme::RADIUS_LG);
                ui.painter().rect(
                    rect,
                    radius,
                    theme::accent_wash().gamma_multiply(0.94),
                    Stroke::new(1.5, theme::accent()),
                    StrokeKind::Inside,
                );
                let center = rect.center();
                let glyph = Rect::from_center_size(center - vec2(0.0, 30.0), Vec2::splat(28.0));
                widgets::paint_icon(ui, glyph, Icon::Folder, theme::accent_strong());
                let title = if probe.paths.len() == 1 {
                    "Drop to add project".to_owned()
                } else {
                    format!("Drop to add {} projects", probe.paths.len())
                };
                ui.painter().text(
                    center + vec2(0.0, 4.0),
                    Align2::CENTER_CENTER,
                    title,
                    theme::medium(13.5),
                    theme::text_strong(),
                );
                if let Some(shown) = &probe.shown {
                    let galley = widgets::single_line(
                        ui,
                        shown,
                        theme::mono(12.0),
                        theme::text_muted(),
                        rect.width() - 32.0,
                    );
                    ui.painter().galley(
                        pos2(center.x - galley.size().x / 2.0, center.y + 18.0),
                        galley,
                        theme::text_muted(),
                    );
                }
            });
    }

    fn paint_note(&mut self, context: &Context) {
        let Some(note) = &self.note else { return };
        let now = Instant::now();
        if now >= note.until {
            self.note = None;
            return;
        }
        let left = note.until - now;
        let opacity = (left.as_secs_f32() / NOTE_FADE).min(1.0);
        context.request_repaint_after(if opacity < 1.0 {
            Duration::from_millis(16)
        } else {
            left - Duration::from_secs_f32(NOTE_FADE)
        });
        let content = context.content_rect();
        let left_edge = self
            .sidebar
            .map_or(content.left(), |sidebar| sidebar.right());
        let center = (left_edge + content.right()) / 2.0;
        egui::Area::new(Id::unique("project-added"))
            .order(Order::Foreground)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(pos2(center, content.bottom() - 28.0))
            .interactable(false)
            .show(context, |ui| {
                ui.multiply_opacity(opacity);
                Frame::new()
                    .fill(theme::raised())
                    .stroke(Stroke::new(1.0, theme::border_strong()))
                    .corner_radius(CornerRadius::same(theme::RADIUS_MD))
                    .inner_margin(Margin::symmetric(12, 9))
                    .shadow(theme::popup_shadow())
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let (badge, _) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            ui.painter().circle_filled(
                                badge.center(),
                                8.0,
                                theme::raised().lerp_to_gamma(theme::success(), 0.16),
                            );
                            widgets::paint_icon(
                                ui,
                                Rect::from_center_size(badge.center(), Vec2::splat(10.0)),
                                Icon::Check,
                                theme::success(),
                            );
                            let (lead, title) = if note.already {
                                ("Already added", note.title.as_str())
                            } else {
                                ("Added", note.title.as_str())
                            };
                            ui.label(
                                RichText::new(lead)
                                    .font(theme::body(12.5))
                                    .color(theme::text()),
                            );
                            ui.label(
                                RichText::new(title)
                                    .font(theme::medium(12.5))
                                    .color(theme::text_strong()),
                            );
                            ui.label(
                                RichText::new(&note.path)
                                    .font(theme::mono(11.0))
                                    .color(theme::text_faint()),
                            );
                        });
                    });
            });
    }
}

pub(crate) fn open_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘O"
    } else {
        "Ctrl O"
    }
}

/// `path` with the home directory written as `~`.
pub(crate) fn abbreviate(path: &str, home: Option<&Path>) -> String {
    let Some(home) = home.and_then(Path::to_str).filter(|home| !home.is_empty()) else {
        return path.to_owned();
    };
    match path.strip_prefix(home) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with(std::path::is_separator) => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_is_written_as_a_tilde_only_at_a_component_boundary() {
        let home = Path::new("/Users/me");
        assert_eq!(abbreviate("/Users/me", Some(home)), "~");
        assert_eq!(
            abbreviate("/Users/me/Code/atlas", Some(home)),
            "~/Code/atlas"
        );
        assert_eq!(abbreviate("/Users/meridian", Some(home)), "/Users/meridian");
        assert_eq!(abbreviate("/srv/code", Some(home)), "/srv/code");
        assert_eq!(abbreviate("/srv/code", None), "/srv/code");
    }
}
