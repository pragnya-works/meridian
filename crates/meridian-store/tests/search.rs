#![expect(clippy::disallowed_methods)]

use meridian_core::domain::{InteractionMode, MessageRole, ModelSelection, RuntimeMode};
use meridian_core::ids::{CommandId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    ForkPoint, MessageInput, OrchestrationCommand, Orchestrator, TerminalRunStatus,
};
use meridian_core::search::SearchQuery;
use meridian_store::{MessageMatches, Store};

async fn run(store: &Store, thread: &ThreadId, command: OrchestrationCommand) {
    let state = store.load_thread(thread.clone()).await.unwrap_or_default();
    let decision = Orchestrator::decide(&state, &command, chrono::Utc::now()).unwrap();
    store.append_command(command, decision).await.unwrap();
}

async fn thread_with(store: &Store, text: &str) -> ThreadId {
    let thread_id = ThreadId::new();
    let command = OrchestrationCommand::ThreadCreate {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        project_id: ProjectId::new(),
        title: "A thread".to_owned(),
        model_selection: ModelSelection {
            provider_instance_id: "replay".to_owned(),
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
            text: text.to_owned(),
            attachments: vec![],
            output_schema: None,
        }),
    };
    run(store, &thread_id, command).await;
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let finished = OrchestrationCommand::ProviderTurnFinished {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: state.runs[0].id.clone(),
        status: TerminalRunStatus::Completed,
        error: None,
    };
    run(store, &thread_id, finished).await;
    thread_id
}

async fn search(store: &Store, query: &str, limit: usize) -> MessageMatches {
    let query = SearchQuery::parse(query).unwrap();
    store.search_messages(query, limit).await.unwrap()
}

fn threads(found: &MessageMatches) -> Vec<ThreadId> {
    found
        .matches
        .iter()
        .map(|found| found.thread_id.clone())
        .collect()
}

#[tokio::test]
async fn the_newest_matching_threads_are_found_one_match_each() {
    let directory = tempfile::tempdir().unwrap();
    let on_disk = Store::open(directory.path().join("meridian.db"))
        .await
        .unwrap();
    for store in [on_disk, Store::open_in_memory().await.unwrap()] {
        assert_eq!(
            search(&store, "needle", 10).await,
            MessageMatches::default()
        );

        let old = thread_with(&store, "an old Needle").await;
        let other = thread_with(&store, "hay").await;
        let new = thread_with(&store, "a needle,\n\nand another NEEDLE").await;

        let found = search(&store, "needle", 10).await;
        assert_eq!(threads(&found), [new.clone(), old.clone()]);
        assert!(!found.more);
        assert_eq!(found.matches[0].role, MessageRole::User);
        assert_eq!(found.matches[0].excerpt, "a needle, and another NEEDLE");

        let first = search(&store, "needle", 1).await;
        assert_eq!(threads(&first), std::slice::from_ref(&new));
        assert!(first.more);
        assert!(!search(&store, "needle", 2).await.more);
        assert_eq!(threads(&search(&store, "hay", 10).await), [other]);

        let archive = OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: new.clone(),
            archived: true,
        };
        run(&store, &new, archive).await;
        assert_eq!(search(&store, "needle", 10).await.matches.len(), 2);
        let delete = OrchestrationCommand::ThreadDelete {
            command_id: CommandId::new(),
            thread_id: new.clone(),
            archived_before: None,
        };
        run(&store, &new, delete).await;
        assert_eq!(threads(&search(&store, "needle", 10).await), [old]);
    }
}

#[tokio::test]
async fn a_search_reads_a_database_that_is_written_to() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().join("meridian.db"))
        .await
        .unwrap();
    thread_with(&store, "needle first").await;
    let writing = store.clone();
    let writer = tokio::spawn(async move {
        for index in 0..100 {
            thread_with(&writing, &format!("needle {index}")).await;
        }
    });
    let mut most = 0;
    while !writer.is_finished() {
        let found = search(&store, "needle", 50).await.matches.len();
        assert!(found >= most, "a search saw less than the one before it");
        most = found;
    }
    writer.await.unwrap();
    assert_eq!(search(&store, "needle", 200).await.matches.len(), 101);
}

#[tokio::test]
async fn a_queued_message_that_was_taken_back_is_not_found() {
    let store = Store::open_in_memory().await.unwrap();
    let thread = thread_with(&store, "first").await;
    let follow_up = |text: &str| OrchestrationCommand::MessageDispatch {
        command_id: CommandId::new(),
        thread_id: thread.clone(),
        message_id: MessageId::new(),
        text: text.to_owned(),
        attachments: vec![],
        output_schema: None,
    };
    run(&store, &thread, follow_up("a turn at work")).await;
    run(&store, &thread, follow_up("needle waiting")).await;
    assert_eq!(search(&store, "needle", 10).await.matches.len(), 1);
    let state = store.load_thread(thread.clone()).await.unwrap();
    let queued = state.runs.last().unwrap().id.clone();
    let cancel = OrchestrationCommand::RunCancelQueued {
        command_id: CommandId::new(),
        thread_id: thread.clone(),
        run_id: queued,
    };
    run(&store, &thread, cancel).await;
    assert_eq!(
        search(&store, "needle", 10).await,
        MessageMatches::default()
    );
}

async fn branch(store: &Store, source: &ThreadId) -> ThreadId {
    let state = store.load_thread(source.clone()).await.unwrap();
    let fork = ThreadId::new();
    let command = OrchestrationCommand::ThreadFork {
        command_id: CommandId::new(),
        thread_id: source.clone(),
        fork_id: fork.clone(),
        point: ForkPoint::After {
            run_id: state.runs[0].id.clone(),
        },
    };
    run(store, source, command).await;
    fork
}

async fn archive(store: &Store, thread: &ThreadId) {
    let command = OrchestrationCommand::ThreadArchive {
        command_id: CommandId::new(),
        thread_id: thread.clone(),
        archived: true,
    };
    run(store, thread, command).await;
}

async fn delete(store: &Store, thread: &ThreadId) {
    archive(store, thread).await;
    let command = OrchestrationCommand::ThreadDelete {
        command_id: CommandId::new(),
        thread_id: thread.clone(),
        archived_before: None,
    };
    run(store, thread, command).await;
}

#[tokio::test]
async fn a_message_a_fork_inherited_is_found_once_in_the_original() {
    let store = Store::open_in_memory().await.unwrap();
    let original = thread_with(&store, "a needle").await;
    let fork = branch(&store, &original).await;
    let found = search(&store, "needle", 10).await;
    assert_eq!(threads(&found), std::slice::from_ref(&original));

    let own = OrchestrationCommand::MessageDispatch {
        command_id: CommandId::new(),
        thread_id: fork.clone(),
        message_id: MessageId::new(),
        text: "a thimble".to_owned(),
        attachments: vec![],
        output_schema: None,
    };
    run(&store, &fork, own).await;
    let found = search(&store, "thimble", 10).await;
    assert_eq!(threads(&found), std::slice::from_ref(&fork));

    archive(&store, &original).await;
    assert_eq!(search(&store, "needle", 10).await.matches.len(), 2);
    delete(&store, &original).await;
    assert_eq!(threads(&search(&store, "needle", 10).await), [fork]);
}

#[tokio::test]
async fn branches_of_branches_show_an_inherited_message_once() {
    let store = Store::open_in_memory().await.unwrap();
    let original = thread_with(&store, "a needle").await;
    let child = branch(&store, &original).await;
    let grandchild = branch(&store, &child).await;
    let only = async || threads(&search(&store, "needle", 10).await);
    assert_eq!(only().await, std::slice::from_ref(&original));

    archive(&store, &child).await;
    assert_eq!(only().await, std::slice::from_ref(&original));
    delete(&store, &child).await;
    assert_eq!(only().await, std::slice::from_ref(&original));

    let sibling = branch(&store, &original).await;
    assert_eq!(only().await, std::slice::from_ref(&original));
    delete(&store, &original).await;
    assert_eq!(only().await, std::slice::from_ref(&sibling));
    delete(&store, &sibling).await;
    assert_eq!(only().await, [grandchild]);
}
