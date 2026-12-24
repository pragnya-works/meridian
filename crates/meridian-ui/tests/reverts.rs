//! Taking file changes back from a turn's card: what each state shows, what
//! the review sends, and the whole way from a click to the files on disk.

mod support;

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    Checkpoint, CheckpointFile, CheckpointStatus, InteractionMode, ModelSelection, Run, RunStatus,
    RuntimeMode, TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{CheckpointId, MessageId, ProjectId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{MessageInput, TerminalRunStatus};
use meridian_core::revert::{
    FileChange, FileRevert, KeptFile, KeptReason, PlannedFile, RevertPreview, RevertStatus,
};
use meridian_provider::{
    ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent, ProviderRegistry,
    ProviderTurnRequest, ReplayProvider,
};
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::{ClientCommand, ClientUpdate, UiClient};
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

type Window = Harness<'static, Shell>;

fn run(thread_id: &ThreadId, status: RunStatus) -> Run {
    Run {
        id: RunId::new(),
        thread_id: thread_id.clone(),
        ordinal: 1,
        status,
        trigger_message_id: None,
        root_node_id: None,
        created_at: support::now(),
        started_at: Some(support::now()),
        completed_at: None,
        error: None,
        metadata: Default::default(),
    }
}

fn revert(status: RevertStatus) -> FileRevert {
    FileRevert {
        status,
        plan: "plan".into(),
        repositories: vec![],
        files: vec!["a.txt".into()],
        kept: vec![],
        error: None,
        requested_at: support::now(),
        updated_at: support::now(),
    }
}

/// A thread with one card for each of `turns`.
fn window(turns: Vec<Option<FileRevert>>) -> Window {
    sized(turns, egui::vec2(1280.0, 820.0))
}

fn sized(turns: Vec<Option<FileRevert>>, size: egui::Vec2) -> Window {
    let (shell, _, thread) = support::shell_with_thread("Files");
    let mut shell = shell.with_motion(Motion::Reduced);
    let state = shell.model.thread.as_mut().unwrap();
    state.turn_items.push(TurnItem {
        id: TurnItemId::new(),
        thread_id: thread.id.clone(),
        run_id: None,
        parent_item_id: None,
        ordinal: 1,
        kind: TurnItemKind::UserMessage,
        status: TurnItemStatus::Completed,
        title: None,
        text: Some("Change the files".into()),
        payload: None,
        created_at: support::now(),
        updated_at: support::now(),
    });
    for (index, revert) in turns.into_iter().enumerate() {
        state.checkpoints.push(Checkpoint {
            id: CheckpointId::new(),
            thread_id: thread.id.clone(),
            run_id: RunId::new(),
            ordinal: index as u32 + 1,
            status: CheckpointStatus::Completed,
            commit_id: Some("after".into()),
            parent_commit_id: Some("before".into()),
            files: vec![CheckpointFile {
                path: "a.txt".into(),
                added_lines: 1,
                removed_lines: 1,
            }],
            diff: None,
            error: None,
            folders: vec![],
            repositories: vec![],
            workspace: None,
            revert,
            created_at: support::now() - chrono::TimeDelta::minutes(5),
        });
    }
    let mut window = Harness::builder()
        .with_size(size)
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), shell);
    window.run_steps(6);
    window.state_mut().take_commands();
    window
}

fn click(window: &mut Window, label: &str) {
    window.get_by_role_and_label(Role::Button, label).click();
    window.run_steps(4);
}

fn disabled(window: &Window, label: &str) -> bool {
    let button = window.get_by_role_and_label(Role::Button, label);
    button.accesskit_node().is_disabled()
}

fn has_button(window: &Window, label: &str) -> bool {
    window
        .query_by_role_and_label(Role::Button, label)
        .is_some()
}

fn checkpoint_id(window: &Window, index: usize) -> CheckpointId {
    let state = window.state().model.thread.as_ref().unwrap();
    state.checkpoints[index].id.clone()
}

fn preview(paths: &[(&str, FileChange, bool)]) -> RevertPreview {
    RevertPreview {
        plan: "the plan".into(),
        turns: 1,
        files: paths
            .iter()
            .map(|(path, change, edited)| PlannedFile {
                path: (*path).into(),
                change: *change,
                edited: *edited,
            })
            .collect(),
        kept: vec![],
        unrecorded_turns: 0,
    }
}

fn answer(window: &mut Window, result: Result<RevertPreview, String>) {
    let checkpoint_id = checkpoint_id(window, 0);
    window.state_mut().apply(ClientUpdate::RevertPreview {
        checkpoint_id,
        result: result.map(Box::new),
    });
    window.run_steps(4);
}

/// The dialog of the only card, with the server's answer in it.
fn reviewing(preview: RevertPreview) -> Window {
    let mut window = window(vec![None]);
    click(&mut window, "Revert");
    window.state_mut().take_commands();
    answer(&mut window, Ok(preview));
    window
}

#[test]
fn a_revert_is_reviewed_before_it_is_sent() {
    let mut window = window(vec![None]);
    click(&mut window, "Revert");
    let id = checkpoint_id(&window, 0);
    let commands = window.state_mut().take_commands();
    assert!(
        matches!(&commands[..], [ClientCommand::PreviewRevert { checkpoint_id, .. }] if *checkpoint_id == id),
        "{commands:?}"
    );
    window.get_by_label("Comparing files…");
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    assert!(
        window.state_mut().take_commands().is_empty(),
        "nothing to confirm yet"
    );

    // An answer for another card, such as one closed before, is not this one's.
    window.state_mut().apply(ClientUpdate::RevertPreview {
        checkpoint_id: CheckpointId::new(),
        result: Err("for someone else".into()),
    });
    window.run_steps(4);
    window.get_by_label("Comparing files…");

    let mut plan = preview(&[
        ("src/a.txt", FileChange::Restore, true),
        ("b.txt", FileChange::Recreate, false),
        ("c.txt", FileChange::Delete, false),
    ]);
    plan.turns = 3;
    plan.unrecorded_turns = 1;
    plan.kept.push(KeptFile {
        path: "big.bin".into(),
        reason: KeptReason::ContentNotRecorded,
    });
    answer(&mut window, Ok(plan));
    window.get_by_label("src/a.txt, Restore, Edited since");
    window.get_by_label("b.txt, Bring back");
    window.get_by_label("c.txt, Delete");
    window.get_by_label("big.bin, Contents not recorded");
    window.get_by_label_contains("this turn and the 2 after it");
    window.get_by_label_contains("1 file was also edited outside these turns");
    window.get_by_label_contains("The changes of 1 turn were not recorded");

    click(&mut window, "Revert 3 files");
    let commands = window.state_mut().take_commands();
    assert!(
        matches!(&commands[..], [ClientCommand::RevertFiles { checkpoint_id, plan, .. }]
            if *checkpoint_id == id && plan == "the plan"),
        "{commands:?}"
    );
    // On its way: neither sent twice nor dismissed.
    assert!(disabled(&window, "Reverting…") && disabled(&window, "Cancel"));
    window.key_press(egui::Key::Enter);
    window.key_press(egui::Key::Escape);
    window.run_steps(4);
    assert!(window.state_mut().take_commands().is_empty());
    window.get_by_label("Revert file changes?");

    window.state_mut().apply(ClientUpdate::RevertRequested {
        checkpoint_id: id,
        result: Ok(()),
    });
    window.run_steps(4);
    assert!(window.query_by_label("Revert file changes?").is_none());
}

#[test]
fn the_review_is_confirmed_with_return_and_left_with_escape() {
    let one = || preview(&[("a.txt", FileChange::Restore, false)]);
    let mut window = reviewing(one());
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    let commands = window.state_mut().take_commands();
    assert!(matches!(&commands[..], [ClientCommand::RevertFiles { .. }]));

    let mut window = reviewing(one());
    window.key_press(egui::Key::Escape);
    window.run_steps(4);
    assert!(window.query_by_label("Revert file changes?").is_none());
    assert!(window.state_mut().take_commands().is_empty());
}

#[test]
fn a_refusal_stays_in_the_dialog_and_can_be_tried_again() {
    let mut window = window(vec![None]);
    click(&mut window, "Revert");
    window.state_mut().take_commands();
    answer(&mut window, Err("Another agent is working".into()));
    window.get_by_label("Another agent is working");
    click(&mut window, "Try again");
    let commands = window.state_mut().take_commands();
    assert!(matches!(
        &commands[..],
        [ClientCommand::PreviewRevert { .. }]
    ));
    answer(
        &mut window,
        Ok(preview(&[("a.txt", FileChange::Restore, false)])),
    );
    click(&mut window, "Revert 1 file");
    window.state_mut().take_commands();
    let checkpoint_id = checkpoint_id(&window, 0);
    window.state_mut().apply(ClientUpdate::RevertRequested {
        checkpoint_id,
        result: Err("the agent is working".into()),
    });
    window.run_steps(4);
    window.get_by_label("the agent is working");
    assert!(!disabled(&window, "Revert 1 file"));
}

#[test]
fn a_lost_connection_never_leaves_the_dialog_waiting() {
    let mut loading = window(vec![None]);
    click(&mut loading, "Revert");
    loading.state_mut().apply(ClientUpdate::Disconnected);
    loading.run_steps(4);
    assert!(disabled(&loading, "Try again"));
    loading.state_mut().apply(ClientUpdate::Connected);
    loading.run_steps(4);
    assert!(!disabled(&loading, "Try again"));

    let mut sent = reviewing(preview(&[("a.txt", FileChange::Restore, false)]));
    click(&mut sent, "Revert 1 file");
    sent.state_mut().apply(ClientUpdate::Disconnected);
    sent.run_steps(4);
    sent.get_by_label_contains("Connection lost before the revert was confirmed");
    assert!(!disabled(&sent, "Cancel"));
}

#[test]
fn nothing_to_revert_offers_only_to_close() {
    let mut window = reviewing(preview(&[]));
    window.get_by_label_contains("already as they were");
    assert!(!has_button(&window, "Cancel"));
    click(&mut window, "Close");
    assert!(window.query_by_label("Revert file changes?").is_none());
}

#[test]
fn a_huge_review_fits_the_smallest_window_and_scrolls() {
    let paths = (0..5000)
        .map(|n| format!("some/folder/file_{n:04}.txt"))
        .collect::<Vec<_>>();
    let paths = paths
        .iter()
        .map(|path| (path.as_str(), FileChange::Restore, true))
        .collect::<Vec<_>>();
    let mut plan = preview(&paths);
    plan.unrecorded_turns = 2;
    plan.kept = (0..50)
        .map(|n| KeptFile {
            path: format!("kept_{n}"),
            reason: KeptReason::ChangedSince,
        })
        .collect();
    let mut window = sized(vec![None], egui::vec2(860.0, 560.0));
    click(&mut window, "Revert");
    answer(&mut window, Ok(plan));
    window.run_steps(4);
    let title = window.get_by_label("Revert file changes?").rect();
    let button = window.get_by_role_and_label(Role::Button, "Revert 5000 files");
    assert!(title.top() >= 0.0 && button.rect().bottom() <= 560.0);
    let drawn = window
        .query_all_by_label_contains("some/folder/file_")
        .count();
    assert!((2..20).contains(&drawn), "only rows in view, got {drawn}");
    let first = window
        .get_by_label("some/folder/file_0000.txt, Restore, Edited since")
        .rect();
    window.hover_at(first.center());
    window.run_steps(2);
    window.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -640.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    window.run_steps(40);
    assert!(
        window
            .query_by_label("some/folder/file_0000.txt, Restore, Edited since")
            .is_none(),
        "the list scrolls"
    );
}

#[test]
fn a_reverted_card_offers_undo_and_covers_the_turns_after_it() {
    let mut window = window(vec![Some(revert(RevertStatus::Reverted)), None]);
    assert!(!has_button(&window, "Revert"));
    assert_eq!(window.query_all_by_label("Reverted").count(), 2);
    let id = checkpoint_id(&window, 0);
    click(&mut window, "Undo");
    let commands = window.state_mut().take_commands();
    assert!(
        matches!(&commands[..], [ClientCommand::UndoRevert { checkpoint_id, .. }] if *checkpoint_id == id),
        "{commands:?}"
    );
}

#[test]
fn cards_wait_while_files_are_written_or_an_agent_works() {
    for (status, text) in [
        (RevertStatus::Reverting, "Reverting…"),
        (RevertStatus::Undoing, "Undoing…"),
    ] {
        let window = window(vec![None, Some(revert(status))]);
        window.get_by_label(text);
        assert!(disabled(&window, "Revert"), "{text}");
        assert!(!has_button(&window, "Undo"));
    }
    let mut working = window(vec![None]);
    let state = working.state_mut().model.thread.as_mut().unwrap();
    let thread_id = state.thread.as_ref().unwrap().id.clone();
    state.runs.push(run(&thread_id, RunStatus::Running));
    working.run_steps(4);
    assert!(disabled(&working, "Revert"));

    let mut archived = window(vec![None]);
    let state = archived.state_mut().model.thread.as_mut().unwrap();
    state.thread.as_mut().unwrap().archived_at = Some(support::now());
    archived.run_steps(4);
    assert!(!has_button(&archived, "Revert"));
}

#[test]
fn a_closed_card_still_says_what_went_wrong() {
    let mut failed = revert(RevertStatus::Failed);
    failed.error = Some("Review it again.".into());
    let failed = window(vec![Some(failed)]);
    failed.get_by_label("Couldn’t revert. Review it again.");
    assert!(!disabled(&failed, "Revert"));

    let mut stuck = revert(RevertStatus::Reverted);
    stuck.error = Some("The disk is full.".into());
    stuck.kept = (0..6)
        .map(|n| KeptFile {
            path: format!("kept_{n}"),
            reason: KeptReason::ChangedSince,
        })
        .collect();
    let stuck = window(vec![Some(stuck)]);
    stuck.get_by_label("Couldn’t undo the revert. The disk is full.");
    stuck.get_by_label("6 files were left as they are");
    stuck.get_by_label("kept_3");
    assert!(stuck.query_by_label("kept_4").is_none());
    stuck.get_by_label("and 2 more");
}

#[test]
fn the_dialog_leaves_with_its_thread() {
    let mut window = reviewing(preview(&[("a.txt", FileChange::Restore, false)]));
    let state = window.state_mut().model.thread.as_mut().unwrap();
    state.checkpoints.clear();
    window.run_steps(4);
    assert!(window.query_by_label("Revert file changes?").is_none());
}

/// Changes two files, then finishes its turn.
struct WritingAgent;

#[async_trait::async_trait]
impl ProviderDriver for WritingAgent {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ReplayProvider::default().descriptor()
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let folder = Path::new(&request.workspace_root);
        for name in ["a.txt", "new.txt"] {
            let file = folder.join(name);
            tokio::fs::write(file, "agent\n").await.unwrap();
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

/// Runs the window as the app does until `done`: updates in, commands out.
fn until(window: &mut Window, client: &UiClient, what: &str, done: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        window.run_steps(2);
        for command in window.state_mut().take_commands() {
            client.send(command);
        }
        if done(window) {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let update = client
            .updates
            .recv_timeout(left)
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
        window.state_mut().apply(update);
    }
}

#[test]
fn clicking_revert_and_undo_changes_the_files_on_disk() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "mine\n").unwrap();
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let thread_id = ThreadId::new();
    let server = tokio.block_on(async {
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(WritingAgent));
        let store = Store::open_in_memory().await.unwrap();
        let runtime = Runtime::with_workspace(store, providers, temp.path().join("data"), true)
            .await
            .unwrap();
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Project".into(),
                workspace_root: folder.display().to_string(),
            })
            .await
            .unwrap();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Files".into(),
                model_selection: ModelSelection {
                    provider_instance_id: "replay".into(),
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
                    text: "go".into(),
                    attachments: vec![],
                    output_schema: None,
                }),
            })
            .await
            .unwrap();
        serve(
            runtime,
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("token".into()),
            },
        )
        .await
        .unwrap()
    });
    let client = UiClient::connect(
        format!("http://{}", server.local_addr()),
        "token".into(),
        Arc::new(|| {}),
    );
    let mut window = Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, shell: &mut Shell| shell.ui(ui),
            Shell::default().with_motion(Motion::Reduced),
        );
    until(&mut window, &client, "the thread", |window| {
        !window.state().model.threads.is_empty()
    });
    for command in window.state_mut().model.select_thread(thread_id) {
        client.send(command);
    }
    let ready = |window: &Window| has_button(window, "Revert") && !disabled(window, "Revert");
    until(&mut window, &client, "the turn's card", ready);

    click(&mut window, "Revert");
    until(&mut window, &client, "the review", |window| {
        has_button(window, "Revert 2 files")
    });
    window.get_by_label("a.txt, Restore");
    window.get_by_label("new.txt, Delete");
    click(&mut window, "Revert 2 files");
    until(&mut window, &client, "the revert", |window| {
        has_button(window, "Undo")
    });
    let read = || std::fs::read_to_string(folder.join("a.txt")).unwrap();
    assert_eq!(read(), "mine\n");
    assert!(!folder.join("new.txt").exists());

    click(&mut window, "Undo");
    until(&mut window, &client, "the undo", ready);
    assert_eq!(read(), "agent\n");
    assert!(folder.join("new.txt").exists());
}
