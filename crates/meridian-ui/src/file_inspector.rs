//! Read-only file inspector: a right-side panel that shows workspace files
//! and the changes a thread made to them.

mod changes;
mod code;
mod view;

pub use changes::FileSelection;
pub(crate) use changes::{file_link, tool_paths};

use crate::client::{ClientCommand, ClientUpdate};
use changes::{Changes, workspace_label};
use egui::{Context, Ui};
use meridian_core::orchestration::DomainEventKind;
use meridian_core::{domain::ThreadState, ids::ThreadId};
use meridian_server::workspace_files::WorkspaceFile;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};

#[derive(Default)]
pub(crate) struct Inspector {
    thread: Option<ThreadId>,
    file: Option<Selected>,
    changes: Changes,
    dirty: bool,
    pub local_editor: bool,
}

pub(crate) struct Selected {
    pub path: String,
    pub source: Option<String>,
    pub line: Option<usize>,
    pub reveal_line: bool,
    pub mode: Mode,
    pub content: Content,
    pub editor: Option<Receiver<Result<(), String>>>,
    pub editor_error: Option<String>,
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
    Unavailable(&'static str),
    Error(String),
}

impl From<Result<WorkspaceFile, String>> for Content {
    fn from(result: Result<WorkspaceFile, String>) -> Self {
        match result {
            Ok(WorkspaceFile::Text {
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
            Ok(WorkspaceFile::NotText) => Self::Unavailable("This is not a UTF-8 text file."),
            Ok(WorkspaceFile::TooLarge) => {
                Self::Unavailable("This file exceeds the 2 MiB preview limit.")
            }
            Err(message) => Self::Error(message),
        }
    }
}

impl Inspector {
    pub(crate) fn is_open(&self, thread: &ThreadId) -> bool {
        self.thread.as_ref() == Some(thread)
    }

    pub(crate) fn follow_thread(&mut self, thread: Option<&ThreadId>) {
        if self.thread.as_ref() != thread {
            self.close();
        }
    }

    pub(crate) fn close(&mut self) {
        self.thread = None;
        self.file = None;
        self.changes.clear();
        self.dirty = false;
    }

    /// Opens the panel on the thread's changed-files list.
    pub(crate) fn open_changes(&mut self, thread: &ThreadId) {
        self.thread = Some(thread.clone());
        self.file = None;
        self.dirty = true;
    }

    pub(crate) fn open(
        &mut self,
        thread: &ThreadId,
        root: Option<&Path>,
        selection: FileSelection,
    ) {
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
        self.file = Some(Selected {
            path,
            line,
            source: source.clone(),
            reveal_line: line.is_some(),
            mode: mode.unwrap_or(if source.is_some() {
                Mode::Changes
            } else {
                Mode::File
            }),
            content: Content::Idle,
            editor: None,
            editor_error: None,
        });
    }

    pub(crate) fn observe(&mut self, update: &ClientUpdate) {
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
                                    payload.get("changes").is_some()
                                        || payload.get("content").is_some()
                                })
                            }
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
                    && matches!(file.content, Content::Loading)
                {
                    file.content = result.clone().into();
                }
            }
            ClientUpdate::Disconnected => {
                if let Some(file) = &mut self.file
                    && matches!(file.content, Content::Loading)
                {
                    file.content = Content::Error("Disconnected while loading the file.".into());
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
            self.changes = state.map_or_else(Changes::new, |state| changes::collect(state, root));
            self.dirty = false;
        }

        ui.spacing_mut().item_spacing.y = 0.0;
        match view::header(ui, self.file.as_mut(), root.filter(|_| self.local_editor)) {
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
            view::HeaderAction::None => {}
        }

        if let Some(file) = &mut self.file {
            view::editor_error(ui, file);
            view::tabs(ui, file);
            let revisions = self.changes.get(&file.path).map_or(&[][..], Vec::as_slice);
            match file.mode {
                Mode::Changes => view::diff(ui, file, revisions),
                Mode::File => {
                    let reload = view::contents(ui, file);
                    if reload || matches!(file.content, Content::Idle) {
                        if connected {
                            file.content = Content::Loading;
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
        } else if let Some(path) = view::changed_files(ui, &self.changes) {
            self.select(path, None, None, Some(Mode::Changes));
            ui.ctx().request_repaint();
        }
    }
}

fn settle_editor(file: &mut Selected) {
    if let Some(receiver) = &file.editor {
        match receiver.try_recv() {
            Ok(result) => {
                file.editor = None;
                file.editor_error = result.err();
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                file.editor = None;
                file.editor_error = Some("Could not open the local editor.".into());
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

fn launch(
    context: &Context,
    root: PathBuf,
    path: String,
    line: Option<usize>,
) -> Receiver<Result<(), String>> {
    let (tx, rx) = mpsc::sync_channel(1);
    let context = context.clone();
    let _ = std::thread::Builder::new()
        .name("meridian-open-editor".into())
        .spawn(move || {
            let result = resolve_inside(&root, &path).and_then(|path| open_editor(&path, line));
            let _ = tx.send(result);
            context.request_repaint();
        });
    rx
}

/// Joins the workspace root and the file for the local editor. Paths that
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

fn open_editor(path: &Path, line: Option<usize>) -> Result<(), String> {
    let launch = |command: &mut Command| {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok_and(|mut child| child.wait().is_ok_and(|status| status.success()))
    };
    // Only launch known IDEs (never a command supplied by a tool result).
    for (executable, goto) in [
        ("code", true),
        ("cursor", true),
        ("windsurf", true),
        ("codium", true),
        ("zed", false),
        ("idea", false),
        ("rustrover", false),
        ("webstorm", false),
        ("pycharm", false),
        ("clion", false),
        ("subl", false),
    ] {
        let mut command = Command::new(executable);
        if let Some(line) = line
            && goto
            && !path.to_string_lossy().contains(':')
        {
            command
                .arg("--goto")
                .arg(format!("{}:{line}", path.display()));
        } else {
            command.arg(path);
        }
        if launch(&mut command) {
            return Ok(());
        }
    }
    if cfg!(target_os = "macos") {
        for bundle in [
            "com.microsoft.VSCode",
            "com.todesktop.230313mzl4w4u92",
            "com.exafunction.windsurf",
            "dev.zed.Zed",
            "com.jetbrains.intellij",
            "com.jetbrains.intellij.ce",
            "com.jetbrains.rustrover",
            "com.jetbrains.WebStorm",
            "com.jetbrains.pycharm",
            "com.jetbrains.CLion",
            "com.sublimetext.4",
            "com.apple.dt.Xcode",
        ] {
            if launch(
                Command::new("/usr/bin/open")
                    .arg("-b")
                    .arg(bundle)
                    .arg(path),
            ) {
                return Ok(());
            }
        }
        if launch(Command::new("/usr/bin/open").arg("-t").arg(path)) {
            return Ok(());
        }
    }
    Err("No local IDE or text editor could open this file.".into())
}
