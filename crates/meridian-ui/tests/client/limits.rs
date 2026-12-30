use super::{Harness, LiveDesktop, live_desktop, next_run};
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_core::ids::{CommandId, MessageId, TurnItemId};
use meridian_core::orchestration::OrchestrationCommand;
use meridian_server::DispatchMessageInput;
use meridian_server::transport::MAX_REQUEST_BYTES;
use meridian_ui::client::{ClientCommand, UiClient};
use meridian_ui::model::{AppModel, ConnectionState};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PAST_EVERY_OLD_LIMIT: usize = 64 * 1024 * 1024;
const ITEMS: usize = 12;

fn headless(live: &LiveDesktop) -> Harness {
    let url = format!("http://{}", live.server.local_addr());
    let mut harness = Harness {
        client: UiClient::connect(url, "navigation-test-token".to_owned(), Arc::new(|| {})),
        model: AppModel::default(),
    };
    harness.wait_until("the thread list", |model| model.threads.len() == 2);
    harness
}

#[test]
fn a_thread_far_past_every_old_size_limit_opens() {
    let mut live = live_desktop();
    live.runtime
        .block_on(live.orchestration.dispatch_message(DispatchMessageInput {
            thread_id: live.alpha.clone(),
            message_id: MessageId::new(),
            text: "go".into(),
        }))
        .unwrap();
    let reply = next_run(&live.runtime, &mut live.replies);
    for number in 0..ITEMS {
        let text = number.to_string().repeat(PAST_EVERY_OLD_LIMIT / ITEMS + 1);
        live.runtime
            .block_on(
                live.orchestration
                    .submit(OrchestrationCommand::ProviderTurnItemUpdate {
                        command_id: CommandId::new(),
                        thread_id: reply.thread_id.clone(),
                        run_id: reply.run_id.clone(),
                        item_id: TurnItemId::new(),
                        parent_item_id: None,
                        kind: TurnItemKind::ToolCall,
                        status: TurnItemStatus::Completed,
                        title: Some(format!("Output {number}")),
                        text: Some(text),
                        payload: None,
                        append_text: false,
                    }),
            )
            .unwrap();
    }
    let mut harness = headless(&live);

    let commands = harness.model.select_thread(live.alpha.clone());
    harness.send(commands);
    let deadline = Instant::now() + Duration::from_secs(60);
    while harness.model.thread.is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        let update = harness.client.updates.recv_timeout(left).unwrap();
        let commands = harness.model.apply(update);
        harness.send(commands);
    }

    let state = harness.model.thread.as_ref().unwrap();
    let bytes: usize = state
        .turn_items
        .iter()
        .filter_map(|item| item.text.as_ref())
        .map(String::len)
        .sum();
    assert!(bytes > PAST_EVERY_OLD_LIMIT, "{bytes}");
    let commands = harness.model.select_thread(live.beta.clone());
    harness.send(commands);
    harness.wait_until("the next small thread on the same connection", |model| {
        model
            .thread
            .as_ref()
            .and_then(|state| state.thread.as_ref())
            .is_some_and(|thread| thread.id == live.beta)
    });
    assert_eq!(harness.model.connection, ConnectionState::Connected);
    assert!(
        harness.model.errors.is_empty(),
        "{:?}",
        harness.model.errors
    );
    drop(harness);
    drop(live.desktop);
    live.runtime.block_on(live.server.shutdown()).unwrap();
}

#[test]
fn a_request_the_server_would_refuse_is_refused_here_and_the_connection_stays() {
    let live = live_desktop();
    let mut harness = headless(&live);

    harness.send([ClientCommand::SendMessage {
        thread_id: live.alpha.clone(),
        message_id: MessageId::new(),
        text: "x".repeat(MAX_REQUEST_BYTES),
        files: vec![],
    }]);
    harness.wait_until("the refusal", |model| {
        model
            .errors
            .iter()
            .any(|error| error.contains("more than the 32 MB"))
    });
    let commands = harness.model.select_thread(live.alpha.clone());
    harness.send(commands);
    harness.wait_until("the same connection to answer", |model| {
        model.thread.is_some()
    });
    assert_eq!(harness.model.connection, ConnectionState::Connected);
    assert_eq!(harness.model.errors.len(), 1, "{:?}", harness.model.errors);
    drop(harness);
    drop(live.desktop);
    live.runtime.block_on(live.server.shutdown()).unwrap();
}
