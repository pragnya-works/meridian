use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::Runtime;
use meridian_server::transport::{TransportConfig, serve};
use meridian_store::Store;
use meridian_ui::client::{ClientCommand, ClientUpdate, UiClient};
use std::sync::Arc;
use std::time::Duration;

fn wait_update<F>(client: &UiClient, mut matches: F) -> ClientUpdate
where
    F: FnMut(&ClientUpdate) -> bool,
{
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for UI client update"
        );
        let update = client.updates.recv_timeout(remaining).unwrap();
        if matches(&update) {
            return update;
        }
    }
}

#[test]
fn native_ui_client_drives_a_replay_turn_over_the_real_websocket() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let store = Store::open_in_memory().await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(ReplayProvider::default()));
        let orchestration = Runtime::new(store, providers).await.unwrap();
        let server = serve(
            orchestration,
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("ui-test-token".to_owned()),
            },
        )
        .await
        .unwrap();

        let client = UiClient::connect(
            format!("http://{}", server.local_addr()),
            "ui-test-token".to_owned(),
        );
        wait_update(&client, |update| matches!(update, ClientUpdate::Connected));

        client
            .commands
            .send(ClientCommand::CreateProject {
                title: "UI test".to_owned(),
                workspace_root: "/tmp/meridian-ui-test".to_owned(),
            })
            .unwrap();
        let projects = wait_update(&client, |update| {
            matches!(update, ClientUpdate::Projects(projects) if !projects.is_empty())
        });
        let ClientUpdate::Projects(projects) = projects else { unreachable!() };
        let project_id = projects[0].id.clone();

        client
            .commands
            .send(ClientCommand::CreateThread {
                project_id,
                title: "UI thread".to_owned(),
                provider_instance_id: "replay".to_owned(),
                model: Some("replay-small".to_owned()),
            })
            .unwrap();
        let threads = wait_update(&client, |update| {
            matches!(update, ClientUpdate::Threads(threads) if !threads.is_empty())
        });
        let ClientUpdate::Threads(threads) = threads else { unreachable!() };
        let thread_id = threads[0].id.clone();

        client.commands.send(ClientCommand::SelectThread(thread_id.clone())).unwrap();
        wait_update(&client, |update| matches!(update, ClientUpdate::ThreadState(_)));
        client
            .commands
            .send(ClientCommand::SendMessage {
                thread_id,
                text: "hello from the native client".to_owned(),
            })
            .unwrap();

        let final_state = wait_update(&client, |update| {
            matches!(
                update,
                ClientUpdate::ThreadState(state)
                    if state.messages.iter().any(|message| message.text.contains("Replay response to: hello from the native client"))
                        && state.runs.iter().all(|run| run.status.is_terminal())
            )
        });
        let ClientUpdate::ThreadState(state) = final_state else { unreachable!() };
        assert!(state.runs.iter().all(|run| run.status.is_terminal()));
        client.commands.send(ClientCommand::Shutdown).unwrap();
        server.shutdown().await.unwrap();
    });
}
