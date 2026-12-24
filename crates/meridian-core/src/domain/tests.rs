use super::ThreadState;
use super::checkpoint::{Checkpoint, CheckpointFile, CheckpointStatus};
use super::provider::{ProviderRequestKind, RuntimeRequest};
use super::thread::{ContextUsage, RuntimeMode};
use super::turn::{AssistantStreamTiming, Run, RunStatus, TurnItem, TurnItemKind, TurnItemStatus};
use crate::ids::{CheckpointId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use chrono::Utc;
#[test]
fn runtime_modes_rank_by_capability() {
    assert!(!RuntimeMode::ApprovalRequired.exceeds(Some(&RuntimeMode::ApprovalRequired)));
    assert!(RuntimeMode::AutoAcceptEdits.exceeds(Some(&RuntimeMode::ApprovalRequired)));
    assert!(RuntimeMode::Auto.exceeds(Some(&RuntimeMode::AutoAcceptEdits)));
    assert!(RuntimeMode::FullAccess.exceeds(Some(&RuntimeMode::Auto)));
    assert!(!RuntimeMode::FullAccess.exceeds(Some(&RuntimeMode::FullAccess)));
    assert!(!RuntimeMode::FullAccess.exceeds(None));
}

#[test]
fn context_fraction_normalizes_and_caps_usage() {
    assert_eq!(ContextUsage::new(25, Some(100)).fraction(), Some(0.25));
    assert_eq!(ContextUsage::new(150, Some(100)).fraction(), Some(1.0));
    assert_eq!(ContextUsage::new(25, Some(0)).fraction(), None);
    assert_eq!(ContextUsage::new(25, None).fraction(), None);
}

#[test]
fn checkpoint_line_totals_sum_all_files() {
    let now = Utc::now();
    let file = |path: &str, added: u32, removed: u32| CheckpointFile {
        path: path.to_owned(),
        added_lines: added,
        removed_lines: removed,
    };
    let checkpoint = Checkpoint {
        id: CheckpointId::new(),
        thread_id: ThreadId::new(),
        run_id: RunId::new(),
        ordinal: 1,
        status: CheckpointStatus::Completed,
        commit_id: None,
        parent_commit_id: None,
        files: vec![file("a", 2, 1), file("b", 3, 4)],
        diff: None,
        error: None,
        created_at: now,
        folders: vec![],
        repositories: vec![],
        workspace: None,
        revert: None,
    };
    assert_eq!(checkpoint.added_lines(), 5);
    assert_eq!(checkpoint.removed_lines(), 5);
}

#[test]
fn turn_items_decode_only_valid_assistant_stream_timing() {
    let timing = AssistantStreamTiming {
        first_chunk_bytes: 2,
        streamed_bytes: 10,
        elapsed_ms: 40,
    };
    let mut item = TurnItem {
        id: TurnItemId::new(),
        thread_id: ThreadId::new(),
        run_id: None,
        parent_item_id: None,
        ordinal: 1,
        kind: TurnItemKind::AssistantMessage,
        status: TurnItemStatus::Streaming,
        title: None,
        text: None,
        payload: Some(serde_json::json!({"stream_timing": timing})),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    assert_eq!(item.assistant_stream_timing(), Some(timing));
    item.payload = None;
    assert_eq!(item.assistant_stream_timing(), None);
    item.payload = Some(serde_json::json!({"stream_timing": {"bad": true}}));
    assert_eq!(item.assistant_stream_timing(), None);
}

#[test]
fn runtime_requests_decode_question_forms_only_for_user_input() {
    let form = crate::user_input::QuestionForm {
        intro: None,
        questions: vec![crate::user_input::Question {
            id: "choice".to_owned(),
            header: None,
            prompt: "Choose".to_owned(),
            options: vec![crate::user_input::QuestionOption {
                label: "One".to_owned(),
                description: None,
            }],
            multiple: false,
            required: true,
            secret: false,
            text: crate::user_input::TextAnswer::Alongside,
        }],
    };
    let mut request = RuntimeRequest {
        id: RuntimeRequestId::new(),
        thread_id: ThreadId::new(),
        run_id: None,
        parent_item_id: None,
        kind: ProviderRequestKind::UserInput,
        prompt: "Choose".to_owned(),
        payload: Some(serde_json::to_value(&form).unwrap()),
        created_at: Utc::now(),
        resolved_at: None,
        decision: None,
        input_status: None,
    };
    assert_eq!(request.question_form(), Some(form));
    request.kind = ProviderRequestKind::Command;
    assert_eq!(request.question_form(), None);
    request.kind = ProviderRequestKind::UserInput;
    request.payload = Some(serde_json::json!({"questions": "bad"}));
    assert_eq!(request.question_form(), None);
    request.payload = None;
    assert_eq!(request.question_form(), None);
}

#[test]
fn empty_thread_state_starts_ordinals_at_one() {
    let state = ThreadState::default();
    assert_eq!(state.next_run_ordinal(), 1);
    assert_eq!(state.next_checkpoint_ordinal(), 1);
    assert_eq!(state.next_item_ordinal(), 1);
}

#[test]
fn directly_constructed_zero_context_windows_have_no_fraction() {
    let usage = ContextUsage {
        used_tokens: 25,
        window_tokens: Some(0),
    };
    assert_eq!(usage.fraction(), None);
}

#[test]
fn ordinals_follow_the_highest_existing_run_checkpoint_and_item() {
    let now = Utc::now();
    let thread_id = ThreadId::new();
    let run_id = RunId::new();
    let state = ThreadState {
        runs: vec![Run {
            id: run_id.clone(),
            thread_id: thread_id.clone(),
            ordinal: 7,
            status: RunStatus::Completed,
            trigger_message_id: None,
            root_node_id: None,
            created_at: now,
            started_at: None,
            completed_at: None,
            error: None,
            metadata: Default::default(),
        }],
        checkpoints: vec![Checkpoint {
            id: CheckpointId::new(),
            thread_id: thread_id.clone(),
            run_id,
            ordinal: 4,
            status: CheckpointStatus::Completed,
            commit_id: None,
            parent_commit_id: None,
            files: vec![],
            diff: None,
            error: None,
            created_at: now,
            folders: vec![],
            repositories: vec![],
            workspace: None,
            revert: None,
        }],
        turn_items: vec![TurnItem {
            id: TurnItemId::new(),
            thread_id,
            run_id: None,
            parent_item_id: None,
            ordinal: 9,
            kind: TurnItemKind::AssistantMessage,
            status: TurnItemStatus::Completed,
            title: None,
            text: None,
            payload: None,
            created_at: now,
            updated_at: now,
        }],
        ..Default::default()
    };
    assert_eq!(state.next_run_ordinal(), 8);
    assert_eq!(state.next_checkpoint_ordinal(), 5);
    assert_eq!(state.next_item_ordinal(), 10);
}
