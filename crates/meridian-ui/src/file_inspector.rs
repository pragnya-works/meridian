//! Read-only file inspector: a right-side panel that shows workspace files
//! and the changes a thread made to them. Code shows in a source canvas,
//! Markdown as a rendered preview or its raw source, and images as images.

mod changes;
mod code;
mod git;
mod git_view;
mod open_with;
mod view;

pub use changes::FileSelection;
pub(crate) use changes::{file_link, tool_paths};

use crate::client::{ClientCommand, ClientUpdate, DecodedImage, LoadedFile};
use crate::local_open::{LocalApp, LocalApps};
use changes::{TurnChanges, workspace_label};
use egui::{ColorImage, Context, TextureHandle, Ui};
use egui_commonmark::CommonMarkCache;
use meridian_core::orchestration::DomainEventKind;
use meridian_core::{domain::ThreadState, ids::ThreadId};
use meridian_server::workspace_files::WorkspaceFile;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

#[derive(Default)]
pub(crate) struct Inspector {
    thread: Option<ThreadId>,
    file: Option<Selected>,
    changes: TurnChanges,
    dirty: bool,
    markdown: CommonMarkCache,
    pub local_apps: bool,
    app_cache: HashMap<String, LocalApps>,
    git: git::Git,
}

pub(crate) struct Selected {
    pub path: String,
    pub source: Option<String>,
    pub line: Option<usize>,
    pub reveal_line: bool,
    pub mode: Mode,
    /// Markdown shows its source instead of the rendered preview.
    pub raw: bool,
    pub content: Content,
    /// A reload is in flight. The contents on screen stay until it answers.
    pub reloading: bool,
    pub opening: Option<Receiver<Result<(), String>>>,
    pub open_error: Option<String>,
    pub apps: AppScan,
    pub apps_refresh: Option<Receiver<Result<LocalApps, String>>>,
    pub apps_revalidate: bool,
    pub apps_dirty: bool,
    pub app_icons: HashMap<String, TextureHandle>,
}

#[derive(Default)]
pub(crate) enum AppScan {
    #[default]
    Idle,
    Loading(Receiver<Result<LocalApps, String>>),
    Ready(LocalApps),
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    File,
    Changes,
}

#[derive(Default)]
pub(crate) enum Content {
    #[default]
    Idle,
    Loading,
    Text {
        text: String,
        lines: Vec<std::ops::Range<usize>>,
        columns: usize,
        truncated: bool,
    },
    Image(Image),
    Unavailable(&'static str),
    Error(String),
}

pub(crate) struct Image {
    pub media_type: String,
    pub size: u64,
    pub state: ImageState,
}

pub(crate) enum ImageState {
    /// Decoded pixels waiting for the UI thread to upload them.
    Decoded(Arc<ColorImage>, [u32; 2]),
    Ready(TextureHandle, [u32; 2]),
    Failed(&'static str),
}

/// Image textures are capped at this many pixels per side.
const MAX_IMAGE_SIDE: u32 = 4096;

/// Turns the server's answer into what the inspector shows, decoding image
/// bytes. Call it off the UI thread: decoding a large image takes a while.
pub(crate) fn load(file: WorkspaceFile) -> LoadedFile {
    match file {
        WorkspaceFile::Text {
            contents,
            truncated,
        } => LoadedFile::Text {
            contents,
            truncated,
        },
        WorkspaceFile::Image {
            media_type,
            data,
            size,
        } => {
            use base64::Engine;
            const INVALID: &str = "The image data could not be read.";
            let image = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|_| INVALID)
                .and_then(|bytes| {
                    let format = image::guess_format(&bytes).map_err(|_| INVALID)?;
                    crate::preview::decode_image(&bytes, format, MAX_IMAGE_SIDE)
                })
                .map(|(pixels, size)| DecodedImage {
                    pixels: Arc::new(pixels),
                    size,
                });
            LoadedFile::Image {
                media_type,
                size,
                image,
            }
        }
        WorkspaceFile::NotText => {
            LoadedFile::Unavailable("This file isn’t text or an image Meridian can preview.")
        }
        WorkspaceFile::TooLarge => LoadedFile::Unavailable(
            "This file is over the preview limit: 2 MiB for text, 10 MiB for images.",
        ),
    }
}

/// Uploads decoded pixels once the inspector shows the image.
fn settle_image(ctx: &Context, path: &str, image: &mut Image) {
    if let ImageState::Decoded(pixels, size) = &image.state {
        let texture = ctx.load_texture(
            format!("inspector:{path}"),
            Arc::unwrap_or_clone(pixels.clone()),
            egui::TextureOptions::LINEAR,
        );
        image.state = ImageState::Ready(texture, *size);
    }
}

pub(crate) fn is_markdown(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["md", "markdown", "mdx", "mdown", "mkd", "mkdn"]
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

impl From<Result<LoadedFile, String>> for Content {
    fn from(result: Result<LoadedFile, String>) -> Self {
        match result {
            Ok(LoadedFile::Text {
                contents,
                truncated,
            }) => {
                let mut offset = 0;
                let mut columns = 0;
                let mut lines: Vec<_> = contents
                    .split_inclusive('\n')
                    .map(|line| {
                        let line_len = line
                            .strip_suffix('\n')
                            .map_or(line, |line| line.strip_suffix('\r').unwrap_or(line))
                            .len();
                        let start = offset;
                        offset += line.len();
                        columns = columns.max(code::columns(&line[..line_len]));
                        start..start + line_len
                    })
                    .collect();
                if contents.ends_with('\n') {
                    lines.push(offset..offset);
                }
                Self::Text {
                    text: contents,
                    lines,
                    columns,
                    truncated,
                }
            }
            Ok(LoadedFile::Image {
                media_type,
                size,
                image,
            }) => Self::Image(Image {
                media_type,
                size,
                state: match image {
                    Ok(decoded) => ImageState::Decoded(decoded.pixels, decoded.size),
                    Err(message) => ImageState::Failed(message),
                },
            }),
            Ok(LoadedFile::Unavailable(message)) => Self::Unavailable(message),
            Err(message) => Self::Error(message),
        }
    }
}

/// App registration is type-wide on macOS. Cache it for the session so
/// reopening a file can paint the finished control immediately; a cached copy
/// is then revalidated off the UI thread. A file without an extension keys on
/// its name, kept apart so `png` the file never borrows `.png`'s apps.
fn app_cache_key(path: &str) -> String {
    let path = Path::new(path);
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) => format!(".{}", extension.to_ascii_lowercase()),
        None => path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase(),
    }
}

impl Inspector {
    pub(crate) fn is_open(&self, thread: &ThreadId) -> bool {
        self.thread.as_ref() == Some(thread)
    }

    fn cached_apps(&self, path: &str) -> Option<LocalApps> {
        self.app_cache.get(&app_cache_key(path)).cloned()
    }

    fn remember_apps(&mut self, path: &str, apps: &LocalApps) {
        self.app_cache.insert(app_cache_key(path), apps.clone());
    }

    pub(crate) fn follow_thread(&mut self, thread: Option<&ThreadId>) {
        if self.thread.as_ref() != thread {
            self.close();
        }
    }

    pub(crate) fn close(&mut self) {
        self.thread = None;
        self.file = None;
        self.changes = TurnChanges::default();
        self.dirty = false;
        self.git.reset();
    }

    /// Opens the panel on the thread's changed-files list.
    pub(crate) fn open_changes(&mut self, thread: &ThreadId) {
        if self.thread.as_ref() != Some(thread) {
            self.git.reset();
        }
        self.thread = Some(thread.clone());
        self.file = None;
        self.dirty = true;
        self.git.invalidate();
    }

    pub(crate) fn open(
        &mut self,
        thread: &ThreadId,
        root: Option<&Path>,
        selection: FileSelection,
    ) {
        if self.thread.as_ref() != Some(thread) {
            self.git.reset();
        }
        self.thread = Some(thread.clone());
        self.dirty = true;
        self.select(
            workspace_label(&selection.path, root),
            selection.line,
            selection.source,
            None,
        );
    }

    fn select(
        &mut self,
        path: String,
        line: Option<usize>,
        source: Option<String>,
        mode: Option<Mode>,
    ) {
        let cached = self.cached_apps(&path);
        let mut selected = Selected {
            path,
            line,
            source: source.clone(),
            reveal_line: line.is_some(),
            // A link to a line wants the source it points into.
            raw: line.is_some(),
            mode: mode.unwrap_or(if source.is_some() {
                Mode::Changes
            } else {
                Mode::File
            }),
            content: Content::Idle,
            reloading: false,
            opening: None,
            open_error: None,
            apps: AppScan::Idle,
            apps_refresh: None,
            apps_revalidate: false,
            apps_dirty: false,
            app_icons: HashMap::new(),
        };
        if let Some(apps) = cached {
            selected.apps = AppScan::Ready(apps);
            selected.apps_revalidate = true;
        }
        self.file = Some(selected);
    }

    pub(crate) fn observe(&mut self, update: &ClientUpdate) {
        if let Some(thread) = &self.thread {
            self.git.observe(thread, update);
        }
        match update {
            ClientUpdate::ThreadState { thread_id, .. } if self.is_open(thread_id) => {
                self.dirty = true;
            }
            ClientUpdate::Events(events) if self.thread.is_some() => {
                self.dirty |= events.iter().any(|event| {
                    Some(&event.event.thread_id) == self.thread.as_ref()
                        && match &event.event.kind {
                            DomainEventKind::TurnItemUpdated { item } => {
                                item.payload.as_ref().is_some_and(|payload| {
                                    ["changes", "content", "locations", "cwd", "rawInput"]
                                        .iter()
                                        .any(|key| payload.get(key).is_some())
                                })
                            }
                            // Folders no snapshot covered show once the turn ends.
                            DomainEventKind::RunUpdated { run } => run.status.is_terminal(),
                            DomainEventKind::CheckpointUpdated { .. }
                            | DomainEventKind::RuntimeRequestUpdated { .. } => true,
                            _ => false,
                        }
                });
            }
            ClientUpdate::WorkspaceFile {
                thread_id,
                path,
                result,
            } => {
                if self.thread.as_ref() == Some(thread_id)
                    && let Some(file) = &mut self.file
                    && file.path == *path
                    && (file.reloading || matches!(file.content, Content::Loading))
                {
                    file.content = result.clone().into();
                    file.reloading = false;
                }
            }
            ClientUpdate::Disconnected => {
                if let Some(file) = &mut self.file {
                    file.reloading = false;
                    if matches!(file.content, Content::Loading) {
                        file.content =
                            Content::Error("Disconnected while loading the file.".into());
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        state: Option<&ThreadState>,
        root: Option<&Path>,
        connected: bool,
        commands: &mut Vec<ClientCommand>,
    ) {
        if self.dirty {
            self.changes =
                state.map_or_else(TurnChanges::default, |state| changes::collect(state, root));
            self.dirty = false;
        }
        if let Some(thread_id) = self.thread.clone()
            && let Some(wait) =
                self.git
                    .poll(&thread_id, connected, std::time::Instant::now(), commands)
        {
            ui.ctx().request_repaint_after(wait);
        }

        ui.spacing_mut().item_spacing.y = 0.0;
        let subtitle = git_view::header_subtitle(&self.git);
        match view::header(
            ui,
            self.file.as_mut(),
            root.filter(|_| self.local_apps),
            &subtitle,
        ) {
            view::HeaderAction::Close => {
                self.close();
                ui.ctx().request_repaint();
                return;
            }
            view::HeaderAction::Back => {
                self.file = None;
                ui.ctx().request_repaint();
                return;
            }
            view::HeaderAction::Refresh => {
                self.git.invalidate();
                self.dirty = true;
                ui.ctx().request_repaint();
            }
            view::HeaderAction::None => {}
        }

        let ready_apps = self.file.as_mut().and_then(|file| {
            if file.apps_dirty
                && let AppScan::Ready(apps) = &file.apps
            {
                file.apps_dirty = false;
                Some((file.path.clone(), apps.clone()))
            } else {
                None
            }
        });
        if let Some((path, apps)) = ready_apps.filter(|(_, apps)| apps.present) {
            self.remember_apps(&path, &apps);
        }

        if let Some(file) = &mut self.file {
            open_with::open_error(ui, file);
            view::tabs(ui, file);
            match file.mode {
                Mode::Changes => {
                    // Turn revisions first, then what Git reports now: the
                    // branch's commits, then the uncommitted work on top.
                    let mut revisions = self
                        .changes
                        .files
                        .get(&file.path)
                        .map_or(Vec::new(), |revisions| revisions.iter().collect::<Vec<_>>());
                    for diff in [&self.git.branch.value, &self.git.uncommitted.value]
                        .into_iter()
                        .flatten()
                    {
                        revisions.extend(diff.revision(&file.path));
                    }
                    view::diff(ui, file, &revisions);
                }
                Mode::File => {
                    if let Content::Image(image) = &mut file.content {
                        settle_image(ui.ctx(), &file.path, image);
                    }
                    let reload = view::contents(ui, file, &mut self.markdown) && !file.reloading;
                    if reload || matches!(file.content, Content::Idle) {
                        if connected {
                            // A reload keeps the file on screen; only a first
                            // load has nothing to show yet.
                            if reload {
                                file.reloading = true;
                            } else {
                                file.content = Content::Loading;
                            }
                            if let Some(thread_id) = &self.thread {
                                commands.push(ClientCommand::LoadWorkspaceFile {
                                    thread_id: thread_id.clone(),
                                    path: file.path.clone(),
                                });
                            }
                        } else {
                            file.content = Content::Error(
                                "Connect to the workspace to view this file.".into(),
                            );
                            ui.ctx().request_repaint();
                        }
                    }
                }
            }
            return;
        }

        let (Some(thread_id), Some(state)) = (self.thread.clone(), state) else {
            if let Some(path) = view::changed_files(ui, &self.changes) {
                self.select_turn_file(path);
                ui.ctx().request_repaint();
            }
            return;
        };
        git_view::tabs(ui, &mut self.git, self.changes.files.len());
        // The dock is laid out first so the list fills what is left.
        egui::Panel::bottom("git-dock")
            .show_separator_line(true)
            .frame(egui::Frame::new())
            .show(ui, |ui| {
                git_view::dock(
                    ui,
                    &mut self.git,
                    git_view::Dock {
                        thread_id: &thread_id,
                        state,
                        connected,
                    },
                    commands,
                );
            });
        match self.git.source.scope() {
            None => {
                if let Some(path) = view::changed_files(ui, &self.changes) {
                    self.select_turn_file(path);
                    ui.ctx().request_repaint();
                }
            }
            Some(scope) => match git_view::file_list(ui, &self.git, scope) {
                Some(git_view::ListAction::Open(path)) => {
                    self.select(
                        path,
                        None,
                        Some(git::Source::revision(scope).to_owned()),
                        Some(Mode::Changes),
                    );
                    ui.ctx().request_repaint();
                }
                Some(git_view::ListAction::Toggle(path)) => self.git.toggle(&path),
                Some(git_view::ListAction::ToggleAll) => self.git.toggle_all(),
                None => {}
            },
        }
        let busy = git::busy(state, &self.git) || !connected;
        git_view::confirm_dialog(ui.ctx(), &mut self.git, &thread_id, commands);
        git_view::pull_request_dialog(ui.ctx(), &mut self.git, &thread_id, busy, commands);
    }

    /// Opens a file from the turn list on its newest turn revision, never on
    /// the live Git diffs listed after it.
    fn select_turn_file(&mut self, path: String) {
        let source = self
            .changes
            .files
            .get(&path)
            .and_then(|revisions| revisions.last())
            .map(|revision| revision.source.clone());
        self.select(path, None, source, Some(Mode::Changes));
    }
}

fn settle_open(file: &mut Selected) {
    if let Some(receiver) = &file.opening {
        match receiver.try_recv() {
            Ok(result) => {
                file.opening = None;
                file.open_error = result.err();
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                file.opening = None;
                file.open_error = Some("Meridian couldn't open the file.".into());
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

fn scan_apps(
    context: &Context,
    root: PathBuf,
    path: String,
) -> Receiver<Result<LocalApps, String>> {
    let (tx, rx) = mpsc::sync_channel(1);
    let context = context.clone();
    let _ = std::thread::Builder::new()
        .name("meridian-scan-apps".into())
        .spawn(move || {
            let result =
                resolve_inside(&root, &path).and_then(|path| crate::local_open::discover(&path));
            let _ = tx.send(result);
            context.request_repaint();
        });
    rx
}

fn launch(
    context: &Context,
    root: PathBuf,
    path: String,
    line: Option<usize>,
    app: LocalApp,
) -> Receiver<Result<(), String>> {
    let (tx, rx) = mpsc::sync_channel(1);
    let context = context.clone();
    let _ = std::thread::Builder::new()
        .name("meridian-open-file".into())
        .spawn(move || {
            let result = resolve_inside(&root, &path)
                .and_then(|path| crate::local_open::open(&path, line, &app));
            let _ = tx.send(result);
            context.request_repaint();
        });
    rx
}

/// Joins the workspace root and the file for a local app. Paths that
/// escape the workspace never reach a launch command.
fn resolve_inside(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = Path::new(relative);
    if path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("The file is outside the workspace.".to_owned());
    }
    Ok(root.join(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use meridian_core::domain::{Run, RunStatus, TurnItem, TurnItemKind, TurnItemStatus};
    use meridian_core::ids::{EventId, RunId, TurnItemId};
    use meridian_core::orchestration::DomainEvent;
    use meridian_store::StoredEvent;

    fn dirtied_by(thread: &ThreadId, kind: DomainEventKind) -> bool {
        let mut inspector = Inspector::default();
        inspector.open_changes(thread);
        inspector.dirty = false;
        inspector.observe(&ClientUpdate::Events(vec![StoredEvent {
            sequence: 1,
            event: DomainEvent {
                id: EventId::new(),
                thread_id: thread.clone(),
                run_id: None,
                occurred_at: Utc::now(),
                kind,
            },
        }]));
        inspector.dirty
    }

    #[test]
    fn the_list_refreshes_when_a_turn_ends_or_states_its_folder() {
        let thread = ThreadId::new();
        let item = TurnItem {
            id: TurnItemId::new(),
            thread_id: thread.clone(),
            run_id: Some(RunId::new()),
            parent_item_id: None,
            ordinal: 1,
            kind: TurnItemKind::ToolCall,
            status: TurnItemStatus::Completed,
            title: None,
            text: None,
            payload: Some(serde_json::json!({"kind": "execute", "rawInput": {"workdir": "/x"}})),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        assert!(dirtied_by(
            &thread,
            DomainEventKind::TurnItemUpdated { item }
        ));
        let run = Run {
            id: RunId::new(),
            thread_id: thread.clone(),
            ordinal: 1,
            status: RunStatus::Completed,
            trigger_message_id: None,
            created_at: Utc::now(),
            started_at: None,
            completed_at: None,
            error: None,
            metadata: Default::default(),
            root_node_id: Default::default(),
        };
        assert!(dirtied_by(&thread, DomainEventKind::RunUpdated { run }));
    }
}
