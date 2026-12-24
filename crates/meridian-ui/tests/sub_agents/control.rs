//! Stopping one sub-agent from the panel, and writing to it.

use super::*;
use egui::accesskit::Role;
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{EventId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{DomainEvent, DomainEventKind, MessageInput, TerminalRunStatus};
use meridian_provider::{
    ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent,
    ProviderRegistry, ProviderTurnRequest, SteerDelivery, SubAgentMessage,
};
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::{Store, StoredEvent};
use meridian_ui::client::{ClientUpdate, UiClient};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

type Window = Harness<'static, Shell>;

const FIELD: Role = Role::MultilineTextInput;

/// A sub-agent at work, open beside the chat, that the agent lets the user
/// stop and message as given.
fn working(stop: bool, message: bool) -> (Window, TurnItemId) {
    let mut chat = Chat::new(RunStatus::Running);
    let launch = chat.add(
        None,
        TurnItemKind::ToolCall,
        TurnItemStatus::Streaming,
        "Audit",
    );
    chat.add(
        Some(&launch),
        TurnItemKind::ToolCall,
        TurnItemStatus::Streaming,
        "Read auth.rs",
    );
    for provider in &mut chat.shell.model.providers {
        provider.capabilities.stop_sub_agents = stop;
        provider.capabilities.message_sub_agents = message;
    }
    let mut window = chat.open();
    click(&mut window, "Sub-agent: Audit");
    window.state_mut().take_commands();
    (window, launch)
}

/// The panel's field; the chat's own comes first.
fn write(window: &mut Window, text: &str) {
    let field = window.get_all_by_role(FIELD).last().unwrap();
    field.focus();
    window.run_steps(2);
    let field = window.get_all_by_role(FIELD).last().unwrap();
    field.type_text(text);
    window.run_steps(2);
}

fn written(window: &Window) -> String {
    let field = window.get_all_by_role(FIELD).last().unwrap();
    field.value().unwrap_or_default()
}

fn fields(window: &Window) -> usize {
    window.query_all_by_role(FIELD).count()
}

/// The messages and stops among what the shell sent.
fn sent(window: &mut Window) -> Vec<ClientCommand> {
    let mut commands = window.state_mut().take_commands();
    commands.retain(|command| {
        matches!(
            command,
            ClientCommand::MessageSubAgent { .. } | ClientCommand::StopSubAgent { .. }
        )
    });
    commands
}

fn message(command: &ClientCommand) -> (&TurnItemId, &TurnItemId, &str) {
    let ClientCommand::MessageSubAgent {
        item_id,
        message_id,
        text,
        ..
    } = command
    else {
        panic!("not a message: {command:?}");
    };
    (item_id, message_id, text)
}

fn answer(window: &mut Window, id: &TurnItemId, result: Result<(), String>) {
    window.state_mut().apply(ClientUpdate::SubAgentMessageSent {
        message_id: id.clone(),
        result,
    });
    window.run_steps(4);
}

/// The message as the server records it below `launch`.
fn record(window: &mut Window, launch: &TurnItemId, id: &TurnItemId, status: TurnItemStatus) {
    let mut item = item(window.state_mut().model.thread.as_mut().unwrap(), launch).clone();
    item.id = id.clone();
    item.parent_item_id = Some(launch.clone());
    item.kind = TurnItemKind::UserMessage;
    item.ordinal = 90;
    item.title = None;
    item.text = Some("recorded".into());
    item.payload = match status {
        TurnItemStatus::Failed => Some(json!({"error": "Too late."})),
        TurnItemStatus::Cancelled => Some(json!({"error": "No answer."})),
        _ => None,
    };
    item.status = status;
    let event = DomainEvent {
        id: EventId::new(),
        thread_id: item.thread_id.clone(),
        run_id: item.run_id.clone(),
        occurred_at: support::now(),
        kind: DomainEventKind::TurnItemUpdated { item },
    };
    let stored = StoredEvent { sequence: 1, event };
    window.state_mut().apply(ClientUpdate::Events(vec![stored]));
    window.run_steps(4);
}

#[test]
fn return_sends_what_is_written_to_that_sub_agent() {
    let (mut window, launch) = working(true, true);
    write(&mut window, "  look at the lexer\n");
    window.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    window.run_steps(2);
    assert!(sent(&mut window).is_empty(), "⇧↵ is a new line");
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    let commands = sent(&mut window);
    let [command] = commands.as_slice() else {
        panic!("one message, not {commands:?}");
    };
    let (to, id, text) = message(command);
    assert_eq!((to, text), (&launch, "look at the lexer"));
    assert_eq!(written(&window), "");
    assert!(shows(&window, "Sending…"));

    // A second one waits its turn, and what is typed meanwhile stays.
    let id = id.clone();
    write(&mut window, "and the parser");
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    assert!(sent(&mut window).is_empty());
    answer(&mut window, &id, Ok(()));
    assert_eq!(written(&window), "and the parser");
    window.get_all_by_label("Send").last().unwrap().click();
    window.run_steps(4);
    let commands = sent(&mut window);
    let (_, second, text) = message(&commands[0]);
    assert_eq!(text, "and the parser");
    assert_ne!(*second, id);
}

#[test]
fn nothing_but_space_is_not_sent() {
    let (mut window, _) = working(true, true);
    for text in ["", "  \n "] {
        write(&mut window, text);
        window.key_press(egui::Key::Enter);
        window.run_steps(4);
        assert!(sent(&mut window).is_empty());
    }
}

#[test]
fn a_refused_message_comes_back_with_the_reason() {
    let (mut window, launch) = working(true, true);
    write(&mut window, "first");
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    let id = message(&sent(&mut window)[0]).1.clone();
    write(&mut window, "second");
    answer(
        &mut window,
        &id,
        Err("this sub-agent is no longer working".into()),
    );
    assert_eq!(written(&window), "first\n\nsecond");
    assert!(shows(&window, "This sub-agent is no longer working."));

    // It ended: the text stays for the user to take along, and cannot go out.
    edit(&mut window, |state| {
        for item in &mut state.turn_items {
            item.status = TurnItemStatus::Completed;
        }
        item(state, &launch).status = TurnItemStatus::Completed;
    });
    assert_eq!(written(&window), "first\n\nsecond");
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    assert!(sent(&mut window).is_empty());
    assert!(shows(&window, "No longer working, so it can’t read this"));
    // Panels close and open without losing it either.
    click(&mut window, "Close agents");
    click(&mut window, "Sub-agent: Audit");
    assert_eq!(written(&window), "first\n\nsecond");
}

#[test]
fn a_lost_connection_cannot_send_a_message_twice() {
    let lose = |window: &mut Window| {
        write(window, "hello");
        window.key_press(egui::Key::Enter);
        window.run_steps(4);
        let id = message(&sent(window)[0]).1.clone();
        window.state_mut().apply(ClientUpdate::Disconnected);
        window.run_steps(4);
        assert_eq!(written(window), "hello");
        assert!(shows(window, "Connection lost"));
        window.key_press(egui::Key::Enter);
        window.run_steps(4);
        assert!(sent(window).is_empty(), "nothing goes out while offline");
        window.state_mut().apply(ClientUpdate::Connected);
        window.run_steps(4);
        id
    };
    // It never arrived: the same message goes out under the same name.
    let (mut window, _) = working(true, true);
    let id = lose(&mut window);
    window.get_all_by_label("Send").last().unwrap().click();
    window.run_steps(4);
    let commands = sent(&mut window);
    assert_eq!(message(&commands[0]).1, &id);

    // Changed, it is another message.
    let (mut window, _) = working(true, true);
    let id = lose(&mut window);
    write(&mut window, " there");
    window.get_all_by_label("Send").last().unwrap().click();
    window.run_steps(4);
    let commands = sent(&mut window);
    let (_, other, text) = message(&commands[0]);
    assert_ne!(other, &id);
    assert_eq!(text, "hello there");

    // Nor does a connection that is lost once more make it the same one.
    let (mut window, _) = working(true, true);
    let id = lose(&mut window);
    window.state_mut().apply(ClientUpdate::Disconnected);
    window.state_mut().apply(ClientUpdate::Connected);
    window.run_steps(4);
    write(&mut window, " there");
    window.get_all_by_label("Send").last().unwrap().click();
    window.run_steps(4);
    let commands = sent(&mut window);
    assert_ne!(message(&commands[0]).1, &id);

    // It did arrive, which the thread tells once it loads again.
    let (mut window, launch) = working(true, true);
    let id = lose(&mut window);
    record(&mut window, &launch, &id, TurnItemStatus::Completed);
    assert_eq!(written(&window), "");
    assert!(!shows(&window, "Connection lost"));

    // What was typed after it stays, and does not go out with it again.
    let (mut window, launch) = working(true, true);
    write(&mut window, "first");
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    let id = message(&sent(&mut window)[0]).1.clone();
    write(&mut window, "second");
    window.state_mut().apply(ClientUpdate::Disconnected);
    window.state_mut().apply(ClientUpdate::Connected);
    window.run_steps(4);
    assert_eq!(written(&window), "first\n\nsecond");
    record(&mut window, &launch, &id, TurnItemStatus::Completed);
    assert_eq!(written(&window), "second");
}

#[test]
fn messages_stand_among_the_steps_and_in_the_panel_only() {
    let (mut window, launch) = working(true, true);
    let id = TurnItemId::new();
    record(&mut window, &launch, &id, TurnItemStatus::Streaming);
    let column = window.get_by_label("Sub-agent: Audit").rect();
    let bubble = painted(&window, "recorded");
    assert_eq!(bubble.len(), 1);
    assert!(bubble[0].left() > column.right());
    assert!(shows(&window, "Sending…"));
    // The sub-agent is still at its step, not at the message.
    assert!(shows(&window, "1 step"));
    assert!(painted(&window, "Read auth.rs").len() >= 2);

    record(&mut window, &launch, &id, TurnItemStatus::Failed);
    assert!(shows(&window, "Not delivered"));
    click(&mut window, "Send again");
    let commands = sent(&mut window);
    let (to, again, text) = message(&commands[0]);
    assert_eq!((to, text), (&launch, "recorded"));
    assert_ne!(again, &id);
    // Not twice while that is on its way.
    assert!(window.query_by_label("Send again").is_none());

    record(&mut window, &launch, &id, TurnItemStatus::Cancelled);
    window.get_by_label("Not confirmed").hover();
    window.run_steps(60);
    assert!(shows(&window, "No answer."));
}

#[test]
fn a_message_on_its_way_does_not_keep_a_sub_agent_alive() {
    let (mut window, launch) = working(true, true);
    edit(&mut window, |state| {
        for item in &mut state.turn_items {
            item.status = TurnItemStatus::Completed;
        }
    });
    record(
        &mut window,
        &launch,
        &TurnItemId::new(),
        TurnItemStatus::Streaming,
    );
    edit(&mut window, |state| {
        item(state, &launch).status = TurnItemStatus::Completed
    });
    window.get_by_label("Agents");
    assert_eq!(fields(&window), 1, "only the chat's own");
}

#[test]
fn a_sub_agent_is_stopped_from_its_view_and_from_the_list() {
    let (mut window, launch) = working(true, true);
    click(&mut window, "Stop this sub-agent");
    let stops = |window: &mut Window| {
        let commands = sent(window);
        let [ClientCommand::StopSubAgent { item_id, .. }] = commands.as_slice() else {
            panic!("one stop, not {commands:?}");
        };
        item_id.clone()
    };
    assert_eq!(stops(&mut window), launch);
    click(&mut window, "Back to all agents");
    click(&mut window, "Stop Audit");
    assert_eq!(stops(&mut window), launch);
    // The row's own click opens the sub-agent, the button's does not.
    window.get_by_label("Open Audit: Read auth.rs");

    let mut state = window.state().model.thread.clone().unwrap();
    item(&mut state, &launch).payload = Some(json!({"kind": "other", "stopRequested": true}));
    edit(&mut window, |shown| *shown = state);
    assert!(window.query_by_label("Stop Audit").is_none());
    click(&mut window, "Open Audit: Stopping");
    assert!(window.query_by_label("Stop this sub-agent").is_none());
    assert_eq!(fields(&window), 1, "a sub-agent that stops reads nothing");
}

#[test]
fn a_sub_agent_its_agent_can_stop_is_offered_a_stop_of_its_own() {
    // As with an agent that decides for each sub-agent.
    let (mut window, launch) = working(false, false);
    assert!(window.query_by_label("Stop this sub-agent").is_none());
    edit(&mut window, |state| {
        item(state, &launch).payload = Some(json!({"kind": "other", "stoppable": true}));
    });
    click(&mut window, "Stop this sub-agent");
    let commands = sent(&mut window);
    assert!(
        matches!(&commands[..], [ClientCommand::StopSubAgent { item_id, .. }] if *item_id == launch),
        "{commands:?}"
    );
    assert_eq!(fields(&window), 1, "it takes no messages");
}

#[test]
fn a_sub_agent_that_takes_messages_is_offered_the_box_while_it_does() {
    // Its agent takes messages for some sub-agents and not others.
    let (mut window, launch) = working(false, false);
    assert_eq!(fields(&window), 1, "only the chat's own");
    let say = |window: &mut Window, payload: serde_json::Value| {
        let state = window.state_mut().model.thread.as_mut().unwrap();
        item(state, &launch).payload = Some(payload);
        window.run_steps(4);
    };
    say(&mut window, json!({"kind": "other", "messageable": true}));
    assert_eq!(fields(&window), 2);
    write(&mut window, "Check the tests too");
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    let commands = sent(&mut window);
    let (to, _, text) = message(&commands[0]);
    assert_eq!((to, text), (&launch, "Check the tests too"));
    say(&mut window, json!({"kind": "other"}));
    assert_eq!(fields(&window), 1);
}

#[test]
fn a_queued_sub_agent_says_so_and_takes_a_message_to_start_with() {
    let (mut window, launch) = working(false, false);
    let state = window.state_mut().model.thread.as_mut().unwrap();
    let row = item(state, &launch);
    row.status = TurnItemStatus::Pending;
    row.payload = Some(json!({"kind": "other", "launchesAgent": true,
                              "stoppable": true, "messageable": true}));
    state
        .turn_items
        .retain(|item| item.parent_item_id.is_none());
    window.run_steps(4);
    assert!(shows(&window, "Queued"));
    assert!(shows(&window, "It reads this when it starts"));
    assert!(window.query_by_label("Stop this sub-agent").is_some());
    write(&mut window, "Start with the tests");
    window.key_press(egui::Key::Enter);
    window.run_steps(4);
    let commands = sent(&mut window);
    let (to, _, text) = message(&commands[0]);
    assert_eq!((to, text), (&launch, "Start with the tests"));
}

#[test]
fn only_what_the_agent_can_do_is_offered() {
    let (window, _) = working(false, false);
    assert_eq!(fields(&window), 1);
    assert!(window.query_by_label("Stop this sub-agent").is_none());

    let (mut window, _) = working(true, false);
    assert_eq!(fields(&window), 1);
    click(&mut window, "Stop this sub-agent");
    assert_eq!(sent(&mut window).len(), 1);

    let (mut window, _) = working(true, true);
    window.state_mut().apply(ClientUpdate::Disconnected);
    window.run_steps(4);
    assert!(shows(&window, "Waiting to reconnect"));
    click(&mut window, "Stop this sub-agent");
    assert!(sent(&mut window).is_empty());
}

#[test]
fn the_box_stays_in_the_panel_at_the_smallest_window() {
    let (mut window, _) = working(true, true);
    window.set_size(egui::vec2(860.0, 560.0));
    window.run_steps(8);
    let line = "a long line that has to wrap in a panel this narrow, again and again\n";
    write(&mut window, &line.repeat(30));
    window.run_steps(4);
    let send = window.get_all_by_label("Send").last().unwrap().rect();
    let close = window.get_by_label("Close agents").rect();
    assert!(send.top() > close.bottom() && send.bottom() <= 560.0);
    assert!(send.right() <= 860.0);
    window.get_all_by_label("Send").last().unwrap().click();
    window.run_steps(4);
    assert_eq!(sent(&mut window).len(), 1);
}

/// An agent with one sub-agent, which works until it is told to go on or is
/// stopped. It repeats what it is told.
#[derive(Default)]
struct Delegating {
    told: Mutex<Vec<String>>,
    stopped: Mutex<bool>,
    change: Notify,
}

#[async_trait::async_trait]
impl ProviderDriver for Delegating {
    fn instance_id(&self) -> &str {
        "replay"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "replay".into(),
            display_name: "Delegating".into(),
            driver: "test".into(),
            capabilities: ProviderCapabilities {
                stop_sub_agents: true,
                message_sub_agents: true,
                ..Default::default()
            },
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: tokio::sync::mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let (thread_id, run_id) = (request.thread.id, request.run.id);
        let launch = TurnItemId::new();
        let update = |id: &TurnItemId, parent: Option<&TurnItemId>, kind, status, text: &str| {
            let is_call = kind == TurnItemKind::ToolCall;
            ProviderEvent::TurnItemUpdate {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                item_id: id.clone(),
                parent_item_id: parent.cloned(),
                kind,
                status,
                title: is_call.then(|| text.to_owned()),
                text: (!is_call).then(|| text.to_owned()),
                payload: is_call.then(|| json!({"kind": "other", "launchesAgent": true})),
                append_text: false,
            }
        };
        let (call, said) = (TurnItemKind::ToolCall, TurnItemKind::AssistantMessage);
        let send = async |event| events.send(event).await.unwrap();
        send(ProviderEvent::TurnStarted {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
        })
        .await;
        send(update(
            &launch,
            None,
            call.clone(),
            TurnItemStatus::Streaming,
            "Audit",
        ))
        .await;
        let mut repeated = 0;
        loop {
            let change = self.change.notified();
            let told = self.told.lock().unwrap().get(repeated).cloned();
            if let Some(text) = told {
                repeated += 1;
                let text = format!("Heard: {text}");
                let (id, done) = (TurnItemId::new(), TurnItemStatus::Completed);
                send(update(&id, Some(&launch), said.clone(), done, &text)).await;
                continue;
            }
            if *self.stopped.lock().unwrap() {
                break;
            }
            change.await;
        }
        send(update(
            &launch,
            None,
            call,
            TurnItemStatus::Cancelled,
            "Audit",
        ))
        .await;
        send(ProviderEvent::TurnFinished {
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            status: TerminalRunStatus::Completed,
            error: None,
        })
        .await;
        Ok(())
    }

    async fn stop_sub_agent(
        &self,
        _thread_id: &ThreadId,
        _run_id: &RunId,
        _launch: &TurnItemId,
    ) -> Result<SteerDelivery, ProviderError> {
        *self.stopped.lock().unwrap() = true;
        self.change.notify_waiters();
        Ok(SteerDelivery::Accepted)
    }

    async fn message_sub_agent(
        &self,
        _thread_id: &ThreadId,
        _run_id: &RunId,
        _launch: &TurnItemId,
        message: SubAgentMessage<'_>,
    ) -> Result<SteerDelivery, ProviderError> {
        self.told.lock().unwrap().push(message.text.to_owned());
        self.change.notify_waiters();
        Ok(SteerDelivery::Accepted)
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
        let update = client.updates.recv_timeout(left);
        let update = update.unwrap_or_else(|_| panic!("timed out waiting for {what}"));
        window.state_mut().apply(update);
    }
}

#[test]
fn writing_to_and_stopping_a_sub_agent_reaches_the_agent_behind_a_real_server() {
    let folder = tempfile::tempdir().unwrap();
    let agent = Arc::new(Delegating::default());
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let thread_id = ThreadId::new();
    let server = tokio.block_on(async {
        let mut providers = ProviderRegistry::default();
        providers.register(agent.clone());
        let store = Store::open_in_memory().await.unwrap();
        let runtime = Runtime::new(store, providers).await.unwrap();
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Project".into(),
                workspace_root: folder.path().display().to_string(),
            })
            .await
            .unwrap();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Work".into(),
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
        let config = TransportConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            auth_token: Some("token".into()),
        };
        serve(runtime, config).await.unwrap()
    });
    let address = format!("http://{}", server.local_addr());
    let client = UiClient::connect(address, "token".into(), Arc::new(|| {}));
    let mut window = Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, shell: &mut Shell| shell.ui(ui),
            Shell::default().with_motion(Motion::Reduced),
        );
    until(&mut window, &client, "the thread", |window| {
        !window.state().model.threads.is_empty() && !window.state().model.providers.is_empty()
    });
    for command in window.state_mut().model.select_thread(thread_id) {
        client.send(command);
    }
    until(&mut window, &client, "the sub-agent", |window| {
        window.query_by_label("Sub-agent: Audit").is_some()
    });
    click(&mut window, "Sub-agent: Audit");

    for text in ["check the lexer", "and the parser"] {
        write(&mut window, text);
        window.key_press(egui::Key::Enter);
        let heard = format!("Heard: {text}");
        until(&mut window, &client, "its answer", |window| {
            shows(window, &heard)
        });
    }
    until(&mut window, &client, "the confirmations", |window| {
        !shows(window, "Sending…")
    });
    assert_eq!(
        *agent.told.lock().unwrap(),
        ["check the lexer", "and the parser"]
    );
    assert_eq!(written(&window), "");

    click(&mut window, "Stop this sub-agent");
    until(&mut window, &client, "the stop", |window| {
        shows(window, "Stopped")
    });
    assert!(*agent.stopped.lock().unwrap());
    assert_eq!(fields(&window), 1);
}
