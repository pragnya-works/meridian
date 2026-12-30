use super::agents::ReplyStep;
use super::desktop::{Desktop, final_reply};
use super::fake_server::{self, Reply, Request, answer};
use super::proxy::Proxy;
use super::terminal::{open_live_terminal, terminal_key, terminal_type, wait_for_terminal_text};
use super::{Harness, LiveDesktop, live_desktop, next_run};
use egui_kittest::kittest::Queryable;
use meridian_core::domain::ThreadState;
use meridian_core::ids::{MessageId, ThreadId};
use meridian_server::DispatchMessageInput;
use meridian_server::terminal::TerminalInput;
use meridian_ui::client::{ClientCommand, ClientUpdate, UiClient};
use meridian_ui::model::{AppModel, ConnectionState};
use serde_json::json;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

const TOKEN: &str = "navigation-test-token";
const OFFLINE: &str = "Meridian is disconnected";

fn through(live: &mut LiveDesktop) -> Proxy {
    let proxy = Proxy::to(&live.runtime, live.server.local_addr());
    live.desktop.client = UiClient::connect(proxy.url.clone(), TOKEN.to_owned(), Arc::new(|| {}));
    live.desktop.client.send(ClientCommand::Refresh);
    live.desktop.wait("the proxied connection", |model| {
        model.connection == ConnectionState::Connected && model.threads.len() == 2
    });
    proxy
}

fn until(desktop: &mut Desktop, what: &str, wanted: impl Fn(&ClientUpdate) -> bool) {
    loop {
        let update = desktop.next_update(what);
        let found = wanted(&update);
        desktop.window.state_mut().apply(update);
        desktop.draw();
        if found {
            return;
        }
    }
}

fn disconnect(desktop: &mut Desktop, proxy: &Proxy) {
    proxy.cut();
    desktop.wait("the lost connection", |model| {
        model.connection == ConnectionState::Disconnected
    });
    desktop
        .window
        .get_by_label_contains("Lost connection to the Meridian server. Reconnecting");
}

#[test]
fn a_dropped_connection_heals_itself_and_no_thread_spins_forever() {
    let mut live = live_desktop();
    let proxy = through(&mut live);
    live.desktop.open("Alpha thread", &live.alpha);
    disconnect(&mut live.desktop, &proxy);

    live.desktop.click("Beta thread");
    live.desktop.wait("the offline load to fail", |model| {
        model.load_error().is_some()
    });
    live.desktop
        .window
        .get_by_label("Couldn’t open this thread");
    live.desktop.window.get_by_label_contains(OFFLINE);
    live.desktop.click("Try again");
    live.desktop
        .wait("the retry to fail", |model| model.load_error().is_some());
    live.desktop.window.get_by_label_contains(OFFLINE);

    live.runtime
        .block_on(live.orchestration.dispatch_message(DispatchMessageInput {
            thread_id: live.beta.clone(),
            message_id: MessageId::new(),
            text: "Sent while the desktop was away".into(),
        }))
        .unwrap();
    let reply = next_run(&live.runtime, &mut live.replies);
    reply.steps.send(ReplyStep::Text("Missed reply")).unwrap();
    reply.steps.send(ReplyStep::Finish).unwrap();

    proxy.restore();
    live.desktop.wait("the thread to load by itself", |model| {
        model.connection == ConnectionState::Connected
            && model.thread.as_ref().and_then(final_reply) == Some("Missed reply")
    });
    live.desktop.window.get_by_label_contains("Missed reply");
    assert!(
        live.desktop
            .window
            .query_by_label_contains("Lost connection")
            .is_none()
    );
    assert!(live.desktop.window.query_by_label("Try again").is_none());

    disconnect(&mut live.desktop, &proxy);
    proxy.restore();
    live.desktop.wait("a second recovery", |model| {
        model.connection == ConnectionState::Connected && !model.is_loading_thread()
    });
    live.desktop.open("Alpha thread", &live.alpha);
    drop(live.desktop);
    live.runtime.block_on(live.server.shutdown()).unwrap();
}

#[test]
fn work_done_offline_is_answered_and_terminals_follow_the_reconnect() {
    let mut live = live_desktop();
    let proxy = through(&mut live);
    live.desktop.open("Alpha thread", &live.alpha);
    open_live_terminal(&mut live.desktop);
    assert!(
        live.desktop
            .window
            .get_by_label("Terminal output")
            .is_focused()
    );
    disconnect(&mut live.desktop, &proxy);
    assert!(
        live.desktop
            .window
            .get_by_label("Terminal output")
            .is_focused()
    );

    let message_id = MessageId::new();
    live.desktop.client.send(ClientCommand::SendMessage {
        thread_id: live.alpha.clone(),
        message_id: message_id.clone(),
        text: "Typed offline".into(),
        files: vec![],
    });
    until(&mut live.desktop, "the refused send", |update| {
        matches!(update, ClientUpdate::MessageSent { message_id: id, result: Err(error) }
            if *id == message_id && error.contains(OFFLINE))
    });

    proxy.restore();
    until(&mut live.desktop, "the terminal to reattach", |update| {
        matches!(update, ClientUpdate::TerminalOpened { result: Ok(_), .. })
    });
    live.desktop.window.get_by_label("Live");
    assert!(
        live.desktop
            .window
            .get_by_label("Terminal output")
            .is_focused()
    );
    terminal_type(&mut live.desktop, "printf 'back-%s\\n' online");
    terminal_key(&mut live.desktop, egui::Key::Enter);
    wait_for_terminal_text(&mut live.desktop, "back-online");

    disconnect(&mut live.desktop, &proxy);
    live.desktop.click("Close terminal");
    proxy.restore();
    live.desktop.wait("the connection after closing", |model| {
        model.connection == ConnectionState::Connected
    });
    live.desktop.client.send(ClientCommand::Refresh);
    for listing in ["on reconnecting", "after the close"] {
        until(&mut live.desktop, listing, |update| {
            matches!(update, ClientUpdate::Providers(_))
        });
    }
    let input = TerminalInput {
        thread_id: live.alpha.clone(),
        data: String::new(),
    };
    assert!(
        live.orchestration.terminal_input(input).is_err(),
        "the terminal closed offline is closed on the server too"
    );
    disconnect(&mut live.desktop, &proxy);
    live.desktop.click("Terminal");
    until(
        &mut live.desktop,
        "the offline open to be refused",
        |update| matches!(update, ClientUpdate::TerminalOpened { result: Err(_), .. }),
    );
    proxy.restore();
    until(
        &mut live.desktop,
        "the waiting terminal to open",
        |update| matches!(update, ClientUpdate::TerminalOpened { result: Ok(_), .. }),
    );
    live.desktop.window.get_by_label("Live");
    drop(live.desktop);
    live.runtime.block_on(live.server.shutdown()).unwrap();
}

#[test]
fn an_app_that_starts_before_its_server_connects_later_and_can_still_quit() {
    let live = live_desktop();
    let proxy = Proxy::to(&live.runtime, live.server.local_addr());
    proxy.cut();
    let client = UiClient::connect(proxy.url.clone(), TOKEN.to_owned(), Arc::new(|| {}));
    let mut harness = Harness {
        client,
        model: AppModel::default(),
    };
    harness.wait_until("the first attempt to fail", |model| {
        model.connection == ConnectionState::Disconnected
    });
    proxy.restore();
    harness.wait_until("the server to be found", |model| {
        model.connection == ConnectionState::Connected && model.threads.len() == 2
    });
    assert_eq!(harness.model.errors.len(), 1, "{:?}", harness.model.errors);

    proxy.cut();
    harness.wait_until("the lost connection", |model| {
        model.connection == ConnectionState::Disconnected
    });
    harness.client.send(ClientCommand::Shutdown);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match harness.client.updates.recv_timeout(left) {
            Ok(_) => {}
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => panic!("the client did not stop while offline"),
        }
    }
    live.runtime.block_on(live.server.shutdown()).unwrap();
}

fn next_request(
    runtime: &tokio::runtime::Runtime,
    requests: &mut tokio::sync::mpsc::UnboundedReceiver<Request>,
    method: &str,
) -> Request {
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let request = requests.recv().await.unwrap();
                if request.method == method {
                    return request;
                }
                request
                    .replies
                    .send(answer(&request.id, json!([])))
                    .unwrap();
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {method} request"))
    })
}

#[test]
fn an_oversized_remote_reply_does_not_trap_the_desktop_in_a_reload_loop() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (url, mut requests) = runtime.block_on(fake_server::serve());
    let mut harness = Harness {
        client: UiClient::connect(
            url.replace("127.0.0.1", "localhost"),
            TOKEN.to_owned(),
            Arc::new(|| {}),
        ),
        model: AppModel::default(),
    };
    harness.wait_until("initial connection", |model| {
        model.connection == ConnectionState::Connected
    });
    let commands = harness.model.select_thread(ThreadId::new());
    harness.send(commands);
    let request = next_request(&runtime, &mut requests, "thread.get");
    request.replies.send(Reply::Oversized).unwrap();
    harness.wait_until("oversize refusal", |model| {
        model.connection == ConnectionState::Disconnected
    });
    assert!(harness.model.load_error().unwrap().contains("128 MiB"));
    harness.wait_until("reconnect", |model| {
        model.connection == ConnectionState::Connected
    });
    assert!(!harness.model.is_loading_thread());
    let commands = harness.model.select_thread(ThreadId::new());
    harness.send(commands);
    let request = next_request(&runtime, &mut requests, "thread.get");
    request
        .replies
        .send(answer(&request.id, json!(ThreadState::default())))
        .unwrap();
    harness.wait_until("a smaller thread", |model| model.thread.is_some());
    assert!(harness.model.load_error().is_none());
}

#[test]
fn a_reply_the_app_cannot_read_fails_that_thread_and_nothing_else() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (url, mut requests) = runtime.block_on(fake_server::serve());
    let mut harness = Harness {
        client: UiClient::connect(url, TOKEN.to_owned(), Arc::new(|| {})),
        model: AppModel::default(),
    };
    harness.wait_until("the connection", |model| {
        model.connection == ConnectionState::Connected
    });
    let thread_id = ThreadId::new();

    let commands = harness.model.select_thread(thread_id.clone());
    harness.send(commands);
    let asked = next_request(&runtime, &mut requests, "thread.get");
    let surprise = json!({"type": "surprise", "id": asked.id});
    asked.replies.send(Reply::Send(surprise)).unwrap();
    harness.wait_until("the unknown reply", |model| {
        model
            .load_error()
            .is_some_and(|error| error.contains("could not read"))
    });

    let commands = harness.model.select_thread(thread_id.clone());
    harness.send(commands);
    let asked = next_request(&runtime, &mut requests, "thread.get");
    let nonsense = answer(&asked.id, json!("nonsense"));
    asked.replies.send(nonsense).unwrap();
    harness.wait_until("the malformed thread", |model| {
        model
            .load_error()
            .is_some_and(|error| error.contains("invalid response payload"))
    });
    assert_eq!(harness.model.connection, ConnectionState::Connected);

    let commands = harness.model.select_thread(thread_id.clone());
    harness.send(commands);
    let asked = next_request(&runtime, &mut requests, "thread.get");
    asked.replies.send(Reply::HangUp).unwrap();
    harness.wait_until("the hang up", |model| {
        model.connection == ConnectionState::Disconnected
    });
    harness.wait_until("the reconnect", |model| {
        model.connection == ConnectionState::Connected && model.is_loading_thread()
    });
    let asked = next_request(&runtime, &mut requests, "thread.get");
    let state = serde_json::to_value(ThreadState::default()).unwrap();
    asked
        .replies
        .send(answer(&asked.id, state.clone()))
        .unwrap();
    harness.wait_until("the thread", |model| model.thread.is_some());

    let unaddressed = json!({"type": "surprise"});
    asked.replies.send(Reply::Send(unaddressed)).unwrap();
    harness.wait_until("the resync", AppModel::is_loading_thread);
    let asked = next_request(&runtime, &mut requests, "thread.get");
    asked.replies.send(answer(&asked.id, state)).unwrap();
    harness.wait_until("the resynced thread", |model| !model.is_loading_thread());
    assert_eq!(harness.model.connection, ConnectionState::Connected);
    assert!(harness.model.thread.is_some());
}
