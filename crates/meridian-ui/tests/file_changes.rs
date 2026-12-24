//! The Turns list against a real server, real Git and an agent that edits
//! the way agents do: mostly through commands that report no diff. Every
//! file a turn changed must be listed, and nothing else.

#[path = "support/sidebar.rs"]
mod sidebar;

#[path = "support/git.rs"]
mod git_support;

use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use git_support::git;
use meridian_core::domain::{
    InteractionMode, ModelSelection, RunStatus, RuntimeMode, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId, TurnItemId};
use meridian_core::orchestration::{MessageInput, TerminalRunStatus};
use meridian_provider::{
    ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent, ProviderRegistry,
    ProviderTurnRequest,
};
use meridian_server::checkpoint::evidence::same_spelling;
use meridian_server::transport::{TransportConfig, TransportHandle, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::UiClient;
use meridian_ui::model::AppModel;
use meridian_ui::shell::Shell;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TOKEN: &str = "file-changes-token";
const BIG: usize = 10 * 1024 * 1024 + 1;

/// Does what its prompt names in the thread's folder, reporting a diff only
/// where a real agent would.
#[derive(Clone)]
struct ShellAgent {
    outside: PathBuf,
}

type Reported = Vec<(TurnItemStatus, Value)>;

fn write(root: &Path, path: &str, text: &[u8]) -> std::io::Result<()> {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(path, text)
}

fn absolute(root: &Path, path: &str) -> String {
    root.join(path).to_string_lossy().into_owned()
}

impl ShellAgent {
    fn work(&self, prompt: &str, root: &Path) -> std::io::Result<Reported> {
        match prompt {
            "one" => self.first_turn(root),
            "two" => second_turn(root),
            "worktree" => worktree_turn(root),
            "deep" => deep_turn(root),
            other => panic!("unexpected prompt {other}"),
        }
    }

    /// Shell edits everywhere a snapshot must look, one edit outside the
    /// folder, and one declined edit that never happened.
    fn first_turn(&self, root: &Path) -> std::io::Result<Reported> {
        for (path, text) in [
            ("src/new.rs", &b"fn new() {}\n"[..]),
            ("README.md", b"base\nmore\n"),
            ("ignored/cache.txt", b"cache\n"),
            ("nested-ignored/lib.rs", b"one\ntwo\n"),
            ("vendor/lib/a.rs", b"one\ntwo\n"),
            ("caf\u{e9} menu.txt", b"soup\n"),
        ] {
            write(root, path, text)?;
        }
        write(root, "big.bin", &vec![b'x'; BIG])?;
        write(&self.outside, "notes.md", b"# Notes\n")?;
        Ok(vec![
            (
                TurnItemStatus::Completed,
                json!({"kind": "execute", "command": "python3 edit.py", "cwd": self.outside}),
            ),
            (
                TurnItemStatus::Cancelled,
                json!({"kind": "edit", "codexType": "fileChange", "changes": [
                    {"path": absolute(root, "declined.rs"), "kind": "add", "diff": "fn d() {}\n"}
                ]}),
            ),
            // An ACP write that reports its path and no diff.
            (
                TurnItemStatus::Completed,
                json!({"kind": "edit", "name": "write",
                    "locations": [{"path": self.outside.join("notes.md")}],
                    "content": [{"type": "content", "content": {"type": "text", "text": "Created file"}}]}),
            ),
        ])
    }
}

/// A shell rename, and a rename the agent reports as a Codex move.
fn second_turn(root: &Path) -> std::io::Result<Reported> {
    std::fs::rename(root.join("src/new.rs"), root.join("src/renamed.rs"))?;
    std::fs::rename(root.join("docs/a.md"), root.join("docs/b.md"))?;
    write(root, "docs/b.md", b"b\n")?;
    let to = absolute(root, "docs/b.md");
    Ok(vec![(
        TurnItemStatus::Completed,
        json!({"kind": "edit", "codexType": "fileChange", "changes": [{
            "path": absolute(root, "docs/a.md"), "kind": "update", "movePath": to,
            "diff": format!("@@ -1 +1 @@\n-a\n+b\n\n\nMoved to: {to}"),
        }]}),
    )])
}

/// Work in a worktree the agent makes beside the project, as agents do to
/// leave the checkout alone. Devin states the folder in its raw input.
fn worktree_turn(root: &Path) -> std::io::Result<Reported> {
    let fix = root.with_file_name("fix");
    let path = fix.to_string_lossy().into_owned();
    git(root, &["worktree", "add", "-q", "-b", "fix", &path]);
    write(&fix, "README.md", b"fixed\n")?;
    git(&fix, &["commit", "-qam", "Fix"]);
    write(&fix, "src/fix.rs", b"fn fix() {}\n")?;
    Ok(vec![(
        TurnItemStatus::Completed,
        json!({"kind": "execute", "rawInput": {"command": "python3 edit.py", "workdir": path}}),
    )])
}

/// Nine repositories inside each other: past what a snapshot follows, so
/// this turn's snapshot fails.
fn deep_turn(root: &Path) -> std::io::Result<Reported> {
    let mut dir = root.to_path_buf();
    for level in 0..9 {
        dir = dir.join(format!("r{level}"));
        std::fs::create_dir_all(&dir)?;
        git(&dir, &["init", "-q"]);
    }
    write(root, "after-deep.txt", b"x\n")?;
    Ok(vec![])
}

#[async_trait::async_trait]
impl ProviderDriver for ShellAgent {
    fn instance_id(&self) -> &str {
        "shell"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "shell".to_owned(),
            display_name: "Shell".to_owned(),
            driver: "test".to_owned(),
            capabilities: Default::default(),
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let root = request
            .thread
            .worktree_path
            .clone()
            .unwrap_or(request.workspace_root.clone());
        let (agent, prompt) = (self.clone(), request.prompt.text.clone());
        let items = tokio::task::spawn_blocking(move || agent.work(&prompt, Path::new(&root)))
            .await
            .map_err(|error| ProviderError::Runtime(error.to_string()))?
            .map_err(|error| ProviderError::Runtime(error.to_string()))?;
        for (status, payload) in items {
            events
                .send(ProviderEvent::TurnItemUpdate {
                    thread_id: request.thread.id.clone(),
                    run_id: request.run.id.clone(),
                    item_id: TurnItemId::new(),
                    parent_item_id: None,
                    kind: TurnItemKind::ToolCall,
                    status,
                    title: Some("Tool".to_owned()),
                    text: None,
                    payload: Some(payload),
                    append_text: false,
                })
                .await
                .map_err(|_| ProviderError::EventConsumerStopped)?;
        }
        events
            .send(ProviderEvent::TurnFinished {
                thread_id: request.thread.id,
                run_id: request.run.id,
                status: TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }
}

const THREAD_TITLE: &str = "Change files";

struct Desktop {
    window: egui_kittest::Harness<'static, Shell>,
    client: UiClient,
}

impl Desktop {
    fn connect(server: &TransportHandle) -> Self {
        Self {
            window: egui_kittest::Harness::builder()
                .with_size(egui::vec2(1280.0, 900.0))
                .build_ui_state(|ui, shell| shell.ui(ui), Shell::default()),
            client: UiClient::connect(
                format!("http://{}", server.local_addr()),
                TOKEN.to_owned(),
                Arc::new(|| {}),
            ),
        }
    }

    fn draw(&mut self) {
        self.window.run_steps(3);
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    /// Applies client updates until the drawn window satisfies `until`.
    fn wait_until(&mut self, reason: &str, until: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        self.draw();
        while !until(self) {
            let update = self
                .client
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for {reason}; listed {:?}; errors: {:?}",
                        self.listed(),
                        self.window.state().model.errors
                    )
                });
            self.window.state_mut().apply(update);
            self.draw();
        }
    }

    fn wait(&mut self, reason: &str, until: impl Fn(&AppModel) -> bool) {
        self.wait_until(reason, |desktop| until(&desktop.window.state().model));
    }

    /// Waits until the thread has `runs` completed runs and as many
    /// snapshots, so the Turns list has everything it will get.
    fn settle(&mut self, runs: usize) {
        self.wait("the turn and its snapshot", |model| {
            model.thread.as_ref().is_some_and(|state| {
                state.runs.len() == runs
                    && state
                        .runs
                        .iter()
                        .all(|run| run.status == RunStatus::Completed)
                    && state.checkpoints.len() == runs
            })
        });
    }

    fn has(&self, role: Role, label: &str) -> bool {
        self.window
            .query_all_by_role(role)
            .any(|node| node.accesskit_node().label().as_deref() == Some(label))
    }

    fn shows(&self, text: &str) -> bool {
        self.window
            .query_all_by_label_contains(text)
            .next()
            .is_some()
    }

    fn open_thread(&mut self, id: &ThreadId) {
        self.wait_until("the thread button in the sidebar", |desktop| {
            sidebar::has_thread(&desktop.window.state().model, id)
                && desktop.has(Role::Button, THREAD_TITLE)
        });
        self.click(Role::Button, THREAD_TITLE);
    }

    fn click(&mut self, role: Role, label: &str) {
        self.window.get_by_role_and_label(role, label).click();
        self.draw();
    }

    /// The Turns list's rows, by the path each names.
    fn listed(&self) -> Vec<String> {
        let mut rows = self
            .window
            .query_all_by_role(Role::Button)
            .filter(|node| {
                node.accesskit_node()
                    .label()
                    .is_some_and(|label| EXPECTED_SHAPE.iter().any(|part| label.contains(part)))
            })
            .filter_map(|node| node.accesskit_node().label())
            .collect::<Vec<_>>();
        rows.sort();
        rows.dedup();
        rows
    }

    fn send(&mut self, text: &str) {
        let editor = self
            .window
            .query_all_by_role(Role::MultilineTextInput)
            .find(|node| node.accesskit_node().label().as_deref() != Some("Commit message"))
            .expect("the composer");
        editor.click();
        editor.type_text(text);
        self.draw();
        self.click(Role::Button, "Send");
    }
}

/// Parts of the path every listed file has: the fixture's names.
const EXPECTED_SHAPE: &[&str] = &[".rs", ".md", ".bin", ".txt", "README"];

struct Host {
    runtime: tokio::runtime::Runtime,
    server: TransportHandle,
}

fn host(data: &Path, outside: &Path) -> (Host, Runtime) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (orchestration, server) = runtime.block_on(async {
        let store = Store::open(data.join("state.sqlite")).await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(ShellAgent {
            outside: outside.to_owned(),
        }));
        let orchestration = Runtime::with_workspace(store, providers, data.join("data"), true)
            .await
            .unwrap();
        let server = serve(
            orchestration.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some(TOKEN.to_owned()),
            },
        )
        .await
        .unwrap();
        (orchestration, server)
    });
    (Host { runtime, server }, orchestration)
}

fn repository(root: &Path) {
    std::fs::create_dir_all(root.join("docs")).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "user.name", "Dev"]);
    std::fs::write(root.join(".gitignore"), "ignored/\n/nested-ignored/\n").unwrap();
    std::fs::write(root.join("README.md"), "base\n").unwrap();
    std::fs::write(root.join("docs/a.md"), "a\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "Initial commit"]);
    // A nested repository the project tracks around, and one it ignores.
    for nested in ["vendor/lib", "nested-ignored"] {
        let dir = root.join(nested);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
    }
    std::fs::write(root.join("vendor/lib/a.rs"), "one\n").unwrap();
    std::fs::write(root.join("nested-ignored/lib.rs"), "one\n").unwrap();
}

#[test]
fn the_turns_list_shows_every_file_a_turn_changed_and_survives_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    let outside = temp.path().join("elsewhere");
    repository(&root);
    let thread_id = ThreadId::new();

    let (first, orchestration) = host(temp.path(), &outside);
    first.runtime.block_on(async {
        let project_id = ProjectId::new();
        orchestration
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Repo".to_owned(),
                workspace_root: root.to_string_lossy().into_owned(),
            })
            .await
            .unwrap();
        orchestration
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: THREAD_TITLE.to_owned(),
                model_selection: ModelSelection {
                    provider_instance_id: "shell".to_owned(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: Some(MessageInput {
                    message_id: MessageId::new(),
                    text: "one".to_owned(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
            .await
            .unwrap();
    });
    drop(orchestration);

    let mut desktop = Desktop::connect(&first.server);
    desktop.open_thread(&thread_id);
    desktop.settle(1);
    desktop.click(Role::Button, "Changed files");
    let notes = outside.join("notes.md");
    let notes = same_spelling(&notes).display().to_string();
    let first_turn = [
        "README.md",
        "big.bin",
        "caf\u{e9} menu.txt",
        "nested-ignored/lib.rs",
        "src/new.rs",
        "vendor/lib/a.rs",
        notes.as_str(),
    ];
    desktop.wait_until("every file of the first turn", |desktop| {
        desktop.has(Role::Tab, "Turns, 7 files")
    });
    let mut expected = first_turn.map(str::to_owned).to_vec();
    expected.sort();
    assert_eq!(desktop.listed(), expected);
    assert!(desktop.shows(&format!(
        "The agent also worked in {}",
        same_spelling(&outside).display()
    )));
    assert!(!desktop.shows("couldn’t record"));
    // The big file is listed by size, never stored.
    desktop.click(Role::Button, "big.bin");
    desktop.wait_until("the big file's revision", |desktop| {
        desktop.shows(&format!("Size: {BIG} bytes"))
    });
    desktop.click(Role::Button, "Back to changed files");

    // The user edits between turns; that is not the agent's change.
    std::fs::write(root.join("USER.md"), "mine\n").unwrap();
    desktop.send("two");
    desktop.settle(2);
    desktop.wait_until("the second turn's files", |desktop| {
        desktop.has(Role::Tab, "Turns, 10 files")
    });
    let mut expected = first_turn
        .iter()
        .copied()
        .chain(["docs/a.md", "docs/b.md", "src/renamed.rs"])
        .map(str::to_owned)
        .collect::<Vec<_>>();
    expected.sort();
    assert_eq!(desktop.listed(), expected);
    assert!(!desktop.has(Role::Button, "USER.md"));
    assert!(!desktop.has(Role::Button, "declined.rs"));
    assert!(!desktop.has(Role::Button, "ignored/cache.txt"));

    // A restart reads the same list back from the store.
    drop(desktop);
    first.runtime.block_on(first.server.shutdown()).unwrap();
    first.runtime.shutdown_timeout(Duration::from_secs(10));
    let (second, orchestration) = host(temp.path(), &outside);
    drop(orchestration);
    let mut desktop = Desktop::connect(&second.server);
    desktop.open_thread(&thread_id);
    desktop.settle(2);
    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the list after a restart", |desktop| {
        desktop.has(Role::Tab, "Turns, 10 files")
    });
    assert_eq!(desktop.listed(), expected);

    // Work in another worktree is listed by its full path.
    desktop.send("worktree");
    desktop.settle(3);
    desktop.wait_until("the worktree's files", |desktop| {
        desktop.has(Role::Tab, "Turns, 12 files")
    });
    let fix = root.canonicalize().unwrap().with_file_name("fix");
    for path in ["README.md", "src/fix.rs"] {
        let path = same_spelling(&fix.join(path)).display().to_string();
        assert!(desktop.has(Role::Button, &path), "{path} is missing");
    }
    assert!(desktop.shows(&format!(
        "The agent also worked in {}.",
        same_spelling(&outside).display()
    )));

    // A turn whose snapshot fails says so instead of looking complete.
    desktop.send("deep");
    desktop.settle(4);
    desktop.wait_until("the failed snapshot notice", |desktop| {
        desktop.shows("Meridian couldn’t record every file changed by 1 of this thread’s turns.")
    });
    drop(desktop);
    second.runtime.block_on(second.server.shutdown()).unwrap();
}
