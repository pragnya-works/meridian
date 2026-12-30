#![expect(clippy::disallowed_methods)]

use super::agents::HeldTurnProvider;
use super::titles::create_title_probe_thread;
use super::{selection, wait_for_run_status};
use meridian_core::domain::{InteractionMode, MessageRole, RunStatus, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::MessageInput;
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::{DispatchMessageInput, Runtime};
use meridian_store::Store;
use std::sync::Arc;
use tokio::time::{Duration, timeout};

#[tokio::test]
async fn restart_preserves_the_queue_and_does_not_replay_an_in_flight_turn() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use chrono::Utc;
    use meridian_core::domain::{Attachment, Project};
    use meridian_core::ids::CommandId;
    use meridian_core::orchestration::{OrchestrationCommand, Orchestrator};
    use meridian_core::user_input::{Answer, AnswerText, InputStatus};
    use meridian_server::attachments::AttachmentUpload;
    use sha2::{Digest, Sha256};

    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("state.sqlite");
    let store = Store::open(&path).await.unwrap();
    let project_id = ProjectId::new();
    let thread_id = ThreadId::new();
    let now = Utc::now();
    store
        .upsert_project(Project {
            id: project_id.clone(),
            title: "Recovery".into(),
            workspace_root: data.path().display().to_string(),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();
    let seed = async |command: OrchestrationCommand| {
        let state = store.load_thread(thread_id.clone()).await.unwrap();
        let decision = Orchestrator::decide(&state, &command, Utc::now()).unwrap();
        store.append_command(command, decision).await.unwrap()
    };
    seed(OrchestrationCommand::ThreadCreate {
        command_id: CommandId::new(),
        project_id,
        thread_id: thread_id.clone(),
        title: "After restart".into(),
        model_selection: selection(),
        runtime_mode: RuntimeMode::FullAccess,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        initial_message: Some(MessageInput {
            message_id: MessageId::new(),
            text: "already sent to provider".into(),
            attachments: vec![],
            output_schema: None,
        }),
    })
    .await;
    let queued = DispatchMessageInput {
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "still waiting".into(),
    };
    let file = b"%PDF-1.4\n% queued attachment fixture\n";
    let attachment = || AttachmentUpload {
        name: "queued.pdf".into(),
        data_base64: STANDARD.encode(file),
    };
    let command = OrchestrationCommand::MessageDispatch {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: queued.message_id.clone(),
        text: queued.text.clone(),
        attachments: vec![Attachment {
            name: "queued.pdf".into(),
            size: file.len(),
            media_type: "application/pdf".into(),
            sha256: hex::encode(Sha256::digest(file)),
        }],
        output_schema: None,
    };
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let decision = Orchestrator::decide(&state, &command, Utc::now()).unwrap();
    let receipt = store
        .append_command_with_files(command, decision, vec![file.to_vec()])
        .await
        .unwrap();
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let first = state.runs[0].id.clone();
    let second = state.runs[1].id.clone();
    let claimed = store.claim_effects(64).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].run_id.as_ref(), Some(&first));
    seed(OrchestrationCommand::ProviderTurnPreparing {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: first.clone(),
    })
    .await;
    seed(OrchestrationCommand::ProviderTurnStarted {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: first.clone(),
    })
    .await;
    let uncertain_message = MessageId::new();
    seed(OrchestrationCommand::MessageSteer {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: uncertain_message.clone(),
        text: "unconfirmed steer".into(),
        attachments: vec![],
        target_run_id: first.clone(),
    })
    .await;
    let claimed = store.claim_effects(64).await.unwrap();
    let [steer_job] = claimed.as_slice() else {
        panic!("expected only the steering request")
    };
    let steering_run = steer_job.run_id.clone().unwrap();
    seed(OrchestrationCommand::ProviderSteerStarted {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: steering_run.clone(),
        target_run_id: first.clone(),
    })
    .await;
    let open_question = meridian_core::ids::RuntimeRequestId::new();
    let sending_question = meridian_core::ids::RuntimeRequestId::new();
    for request_id in [&open_question, &sending_question] {
        seed(OrchestrationCommand::ProviderPermissionRequest {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: first.clone(),
            request_id: request_id.clone(),
            parent_item_id: None,
            kind: meridian_core::domain::ProviderRequestKind::UserInput,
            prompt: "Agent needs your input".into(),
            payload: Some(serde_json::json!({"intro":null,"questions":[{
                "id":"q","header":null,"prompt":"Which environment?","options":[],
                "multiple":false,"required":true,"secret":true,"text":"instead"
            }]})),
        })
        .await;
    }
    seed(OrchestrationCommand::UserInputResolve {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        request_id: sending_question.clone(),
        answers: Some(
            [(
                "q".into(),
                Answer {
                    text: Some(AnswerText("Staging only".into())),
                    choices: vec![],
                },
            )]
            .into_iter()
            .collect(),
        ),
    })
    .await;
    drop(store);

    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(ReplayProvider::default()));
    let recovered = Runtime::new(Store::open(&path).await.unwrap(), providers)
        .await
        .unwrap();
    let mut events = recovered.subscribe_events();
    let competitor = Runtime::new(
        Store::open(&path).await.unwrap(),
        ProviderRegistry::default(),
    )
    .await;
    assert!(matches!(
        competitor,
        Err(meridian_server::RuntimeError::Store(
            meridian_store::StoreError::RuntimeAlreadyRunning
        ))
    ));
    if recovered.load_thread(thread_id.clone()).await.unwrap().runs[0].status
        != RunStatus::Interrupted
    {
        wait_for_run_status(&mut events, &first, RunStatus::Interrupted).await;
    }
    let state = recovered.load_thread(thread_id.clone()).await.unwrap();
    for (id, expected) in [
        (open_question, InputStatus::Closed),
        (sending_question, InputStatus::Unconfirmed),
    ] {
        let request = state
            .runtime_requests
            .iter()
            .find(|request| request.id == id)
            .unwrap();
        assert_eq!(request.input_status, Some(expected));
        assert!(request.resolved_at.is_some());
        assert!(
            recovered
                .resolve_user_input(thread_id.clone(), id, None)
                .await
                .is_err()
        );
    }
    assert!(
        !serde_json::to_string(&recovered.events_after(0, 200).await.unwrap())
            .unwrap()
            .contains("Staging only")
    );
    assert!(state.thread.unwrap().queue_paused);
    assert_eq!(state.runs[1].status, RunStatus::Queued);
    assert_eq!(
        state
            .runs
            .iter()
            .find(|run| run.id == steering_run)
            .unwrap()
            .status,
        RunStatus::Failed
    );
    assert!(
        state
            .messages
            .iter()
            .any(|message| message.id == uncertain_message
                && message.status == meridian_core::domain::MessageStatus::Failed)
    );
    assert!(
        state
            .messages
            .iter()
            .all(|message| message.role == MessageRole::User)
    );

    let duplicate = recovered
        .dispatch_message_with_attachments(queued.clone(), None, vec![attachment()])
        .await
        .unwrap();
    assert!(duplicate.duplicate);
    assert_eq!(
        (duplicate.first_sequence, duplicate.last_sequence),
        (receipt.first_sequence, receipt.last_sequence)
    );
    let conflict = recovered
        .dispatch_message_with_attachments(
            DispatchMessageInput {
                text: "changed payload".into(),
                ..queued.clone()
            },
            None,
            vec![attachment()],
        )
        .await;
    assert!(matches!(
        conflict,
        Err(meridian_server::RuntimeError::Store(
            meridian_store::StoreError::MessageIdConflict
        ))
    ));
    let simultaneous = DispatchMessageInput {
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: "same client retry".into(),
    };
    let (left, right) = tokio::join!(
        recovered.dispatch_message(simultaneous.clone()),
        recovered.dispatch_message(simultaneous.clone())
    );
    let (left, right) = (left.unwrap(), right.unwrap());
    assert_ne!(left.duplicate, right.duplicate);
    assert_eq!(left.first_sequence, right.first_sequence);
    let state = recovered.load_thread(thread_id.clone()).await.unwrap();
    assert_eq!(
        state
            .runs
            .iter()
            .filter(|run| run.trigger_message_id.as_ref() == Some(&simultaneous.message_id))
            .count(),
        1
    );
    let duplicate_run = state.runs.last().unwrap().id.clone();
    recovered
        .cancel_queued_run(thread_id.clone(), duplicate_run)
        .await
        .unwrap();
    recovered.resume_queue(thread_id.clone()).await.unwrap();
    wait_for_run_status(&mut events, &second, RunStatus::Completed).await;
    let copies = std::fs::read_dir(data.path().join("state.sqlite.attachments"))
        .unwrap()
        .map(|entry| std::fs::read(entry.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(copies, [file.to_vec()]);
    let state = recovered.load_thread(thread_id).await.unwrap();
    assert_eq!(state.runs.len(), 4);
    let answers = state
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Assistant)
        .collect::<Vec<_>>();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].run_id.as_ref(), Some(&second));
}

#[tokio::test]
async fn a_runtime_opened_after_the_last_handle_drops_waits_for_in_flight_effects() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state.sqlite");
    let provider = Arc::new(HeldTurnProvider::new());
    let mut providers = ProviderRegistry::default();
    providers.register(provider.clone());
    let runtime = Runtime::new(Store::open(&path).await.unwrap(), providers)
        .await
        .unwrap();
    let mut events = runtime.subscribe_events();
    let (thread_id, run_id) = create_title_probe_thread(&runtime, "hold the turn").await;
    wait_for_run_status(&mut events, &run_id, RunStatus::Running).await;

    drop(runtime);
    let mut reopened = Box::pin(Runtime::new(
        Store::open(&path).await.unwrap(),
        ProviderRegistry::default(),
    ));
    let waiting =
        std::future::poll_fn(|cx| std::task::Poll::Ready(reopened.as_mut().poll(cx).is_pending()))
            .await;
    assert!(
        waiting,
        "the new runtime must wait, not fail or start early"
    );

    provider.release.notify_one();
    let reopened = timeout(Duration::from_secs(60), reopened)
        .await
        .expect("timed out waiting for the lock handover")
        .unwrap();
    let state = reopened.load_thread(thread_id).await.unwrap();
    assert_eq!(state.runs[0].status, RunStatus::Completed);
}
