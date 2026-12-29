mod changes;
mod code;
mod content;
mod git;
mod git_view;
mod open_with;
#[cfg(test)]
mod tests;
mod view;

use crate::client::{ClientCommand, ClientUpdate};
use crate::local_open::{LocalApp, LocalApps};
pub use changes::FileSelection;
use changes::{TurnChanges, workspace_label};
pub(crate) use changes::{file_link, tool_paths};
pub(crate) use content::{AppScan, Content, Mode, load};
use content::{app_cache_key, settle_image};
use egui::{Context, TextureHandle, Ui};
use egui_commonmark::CommonMarkCache;
use meridian_core::domain::ThreadState;
use meridian_core::ids::ThreadId;
use meridian_core::orchestration::DomainEventKind;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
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
    pub raw: bool,
    pub content: Content,
    pub reloading: bool,
    pub opening: Option<Receiver<Result<(), String>>>,
    pub open_error: Option<String>,
    pub apps: AppScan,
    pub apps_refresh: Option<Receiver<Result<LocalApps, String>>>,
    pub apps_revalidate: bool,
    pub apps_dirty: bool,
    pub app_icons: HashMap<String, TextureHandle>,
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
                    let taken_back = self.changes.taken_back.get(&file.path);
                    let taken_back = taken_back.map(|reverted| reverted.undo_hint());
                    view::diff(ui, file, &revisions, taken_back);
                }
                Mode::File => {
                    if let Content::Image(image) = &mut file.content {
                        settle_image(ui.ctx(), &file.path, image);
                    }
                    let reload = view::contents(ui, file, &mut self.markdown) && !file.reloading;
                    if reload || matches!(file.content, Content::Idle) {
                        if connected {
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
            if let Some(path) = view::changed_files(ui, &self.changes, true) {
                self.select_turn_file(path);
                ui.ctx().request_repaint();
            }
            return;
        };
        if let Some(git_view::ListAction::ToggleAll) =
            git_view::scope_bar(ui, &mut self.git, self.changes.files.len())
        {
            self.git.toggle_all();
        }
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
                if let Some(path) = view::changed_files(ui, &self.changes, false) {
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
