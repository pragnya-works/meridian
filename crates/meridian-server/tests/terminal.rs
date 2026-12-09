use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use meridian_core::ids::ThreadId;
use meridian_server::terminal::{
    TerminalError, TerminalEvent, TerminalInput, TerminalResizeInput, TerminalService,
};
use std::time::Duration;

fn input(thread_id: &ThreadId, text: &str) -> TerminalInput {
    TerminalInput {
        thread_id: thread_id.clone(),
        data: BASE64.encode(text),
    }
}

async fn output_until(
    events: &mut tokio::sync::broadcast::Receiver<TerminalEvent>,
    needle: &str,
) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut output = String::new();
    while !output.contains(needle) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for {needle}; got {output:?}"
        );
        let event = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("terminal event deadline")
            .expect("terminal event channel");
        if let TerminalEvent::Output { data, .. } = event {
            output.push_str(&String::from_utf8_lossy(&BASE64.decode(data).unwrap()));
        }
    }
    output
}

#[tokio::test]
async fn a_terminal_runs_commands_in_its_workspace() {
    let service = TerminalService::default();
    let mut events = service.subscribe();
    let thread_id = ThreadId::new();
    let cwd = std::env::current_dir().unwrap();
    let snapshot = service
        .open(thread_id.clone(), 24, 80, cwd.to_str().unwrap())
        .expect("open terminal");
    assert!(snapshot.running);

    let marker = "meridian-terminal-proof";
    service
        .input(&input(&thread_id, &format!("printf '{marker}\\n'\n")))
        .expect("write command");
    let output = output_until(&mut events, marker).await;
    assert!(output.contains(marker));

    service
        .input(&input(&thread_id, "exit\n"))
        .expect("write exit");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for shell exit");
        let event = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("terminal event deadline")
            .expect("terminal event channel");
        if matches!(event, TerminalEvent::Exit { .. }) {
            break;
        }
    }
}

#[tokio::test]
async fn a_terminal_resizes_and_reports_bad_input_without_killing_the_session() {
    let service = TerminalService::default();
    let thread_id = ThreadId::new();
    let cwd = std::env::current_dir().unwrap();
    service
        .open(thread_id.clone(), 24, 80, cwd.to_str().unwrap())
        .expect("open terminal");
    service
        .resize(&TerminalResizeInput {
            thread_id: thread_id.clone(),
            rows: 30,
            cols: 100,
        })
        .expect("resize terminal");
    assert!(matches!(
        service.input(&TerminalInput {
            thread_id: thread_id.clone(),
            data: "not base64".into(),
        }),
        Err(TerminalError::InvalidInputEncoding)
    ));
    service.close(&thread_id);
    // Closing again is not an error: the terminal is already in that state.
    service.close(&thread_id);
    assert!(matches!(
        service.input(&input(&thread_id, "echo nope\n")),
        Err(TerminalError::SessionMissing)
    ));
}

async fn exit_of(
    events: &mut tokio::sync::broadcast::Receiver<TerminalEvent>,
    thread: &ThreadId,
) -> u64 {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("terminal exit deadline")
            .expect("terminal event channel");
        if let TerminalEvent::Exit {
            thread_id, session, ..
        } = event
            && &thread_id == thread
        {
            return session;
        }
    }
}

#[tokio::test]
async fn exited_shells_free_their_slots_and_each_shell_has_its_own_session() {
    let service = TerminalService::default();
    let mut events = service.subscribe();
    let cwd = std::env::current_dir().unwrap();
    let cwd = cwd.to_str().unwrap();
    let mut sessions = std::collections::HashSet::new();
    for _ in 0..16 {
        let thread = ThreadId::new();
        let snapshot = service.open(thread.clone(), 24, 80, cwd).unwrap();
        service.input(&input(&thread, "exit\n")).unwrap();
        assert_eq!(exit_of(&mut events, &thread).await, snapshot.session);
        assert!(sessions.insert(snapshot.session));
    }
    // Sixteen shells have exited, so none of them holds a slot.
    let thread = ThreadId::new();
    let first = service
        .open(thread.clone(), 24, 80, cwd)
        .expect("a slot after sixteen exits");

    // A reopened thread gets a new session, and the old shell's exit says so.
    service.close(&thread);
    let second = service.open(thread.clone(), 24, 80, cwd).unwrap();
    assert_ne!(first.session, second.session);
    assert_eq!(exit_of(&mut events, &thread).await, first.session);
    service.close(&thread);
}

#[tokio::test]
async fn deleting_a_thread_by_hand_or_by_retention_ends_its_shell() {
    use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode, Thread};
    use meridian_core::ids::ProjectId;
    use meridian_server::terminal::TerminalOpenInput;
    use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime, RuntimeError};

    let workspace = tempfile::tempdir().unwrap();
    let store = meridian_store::Store::open_in_memory().await.unwrap();
    let mut providers = meridian_provider::ProviderRegistry::default();
    providers.register(std::sync::Arc::new(
        meridian_provider::ReplayProvider::default(),
    ));
    let runtime = Runtime::new(store, providers).await.unwrap();
    let mut events = runtime.terminal_events();
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Terminal lifetime".into(),
            workspace_root: workspace.path().to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let archived_thread = || async {
        let thread_id = ThreadId::new();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id: project_id.clone(),
                title: "Shell".into(),
                model_selection: ModelSelection {
                    provider_instance_id: "replay".into(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: RuntimeMode::Auto,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: None,
            })
            .await
            .unwrap();
        let snapshot = runtime
            .open_terminal(TerminalOpenInput {
                thread_id: thread_id.clone(),
                rows: 24,
                cols: 80,
            })
            .await
            .unwrap();
        runtime
            .set_thread_archived(thread_id.clone(), true)
            .await
            .unwrap();
        (thread_id, snapshot.session)
    };
    let gone = |thread_id: &ThreadId| {
        matches!(
            runtime.terminal_input(input(thread_id, "true\n")),
            Err(RuntimeError::Terminal(TerminalError::SessionMissing))
        )
    };

    let (by_hand, session) = archived_thread().await;
    runtime.delete_thread(by_hand.clone()).await.unwrap();
    assert!(gone(&by_hand));
    assert_eq!(exit_of(&mut events, &by_hand).await, session);

    let (expired, session) = archived_thread().await;
    let later = chrono::Utc::now() + Thread::ARCHIVE_RETENTION;
    assert_eq!(runtime.delete_expired_archives(later).await.unwrap(), 1);
    assert!(gone(&expired));
    assert_eq!(exit_of(&mut events, &expired).await, session);
}
