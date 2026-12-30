use super::{replace, value};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_provider::ProviderRegistry;
use meridian_server::Runtime;
use meridian_server::custom_models::{
    CustomModelSettings, CustomReasoning, ModelProtocol, SavedCustomModel,
};
use meridian_server::transport::{TransportConfig, serve};
use meridian_store::Store;
use meridian_ui::client::UiClient;
use meridian_ui::model::ConnectionState;
use meridian_ui::shell::Shell;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Desktop {
    window: Harness<'static, Shell>,
    client: UiClient,
}

impl Desktop {
    fn draw(&mut self) {
        self.window.run_steps(3);
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    fn wait_for(&mut self, label: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.window.query_by_label(label).is_none() {
            let update = self
                .client
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for {label:?}; errors: {:?}",
                        self.window.state().model.errors
                    )
                });
            self.window.state_mut().apply(update);
            self.draw();
        }
    }

    pub(super) fn click(&mut self, label: &str) {
        self.window.get_by_label(label).click_accesskit();
        self.draw();
    }
}

async fn completion_endpoint(
    listener: tokio::net::TcpListener,
    seen: std::sync::mpsc::Sender<(String, Option<String>)>,
) {
    loop {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        let mut request = Vec::new();
        let mut chunk = [0; 4096];
        let (head, body_start) = loop {
            let read = socket.read(&mut chunk).await.unwrap();
            assert!(read > 0, "the request ended early");
            request.extend_from_slice(&chunk[..read]);
            if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                break (String::from_utf8(request[..end].to_vec()).unwrap(), end + 4);
            }
        };
        let header = |name: &str| {
            head.lines().skip(1).find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_owned())
            })
        };
        let length: usize = header("content-length").unwrap().parse().unwrap();
        while request.len() < body_start + length {
            let read = socket.read(&mut chunk).await.unwrap();
            assert!(read > 0, "the request body ended early");
            request.extend_from_slice(&chunk[..read]);
        }
        let line = head.lines().next().unwrap().to_owned();
        seen.send((line, header("authorization"))).unwrap();
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"OK"}}]}"#;
        socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    }
}

#[cfg(unix)]
#[test]
fn the_desktop_edits_a_saved_model_over_the_real_connection() {
    use std::os::unix::fs::PermissionsExt;
    let data = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let key = "sk-saved-desktop-key";
    let (seen, requests) = std::sync::mpsc::channel();
    let (orchestration, server, upstream) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let upstream = listener.local_addr().unwrap();
        tokio::spawn(completion_endpoint(listener, seen));
        let settings = data.path().join("custom-models.json");
        tokio::fs::write(
            &settings,
            serde_json::json!([{
                "id": "team-coder", "name": "Team Coder", "model": "vendor/old",
                "endpoint": format!("http://{upstream}/old/v1"), "protocol": "open_ai",
                "api_key": key, "context_tokens": 32768, "output_tokens": 4096,
            }])
            .to_string(),
        )
        .await
        .unwrap();
        tokio::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o600))
            .await
            .unwrap();
        let orchestration = Runtime::with_workspace(
            Store::open_in_memory().await.unwrap(),
            ProviderRegistry::default(),
            data.path().into(),
            false,
        )
        .await
        .unwrap();
        let server = serve(
            orchestration.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("edit-test-token".to_owned()),
            },
        )
        .await
        .unwrap();
        (orchestration, server, upstream)
    });
    let mut desktop = Desktop {
        window: Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .build_ui_state(|ui, shell| shell.ui(ui), Shell::default()),
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            "edit-test-token".to_owned(),
            Arc::new(|| {}),
        ),
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    while desktop.window.state().model.connection != ConnectionState::Connected {
        let update = desktop
            .client
            .updates
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the desktop did not connect");
        desktop.window.state_mut().apply(update);
    }
    desktop.draw();

    desktop
        .window
        .get_by_role_and_label(Role::Button, "Custom models")
        .click();
    desktop.draw();
    desktop.wait_for("Edit Team Coder");
    desktop.click("Edit Team Coder");
    assert_eq!(
        value(&desktop.window, "Endpoint URL"),
        Some(format!("http://{upstream}/old/v1/"))
    );
    let edited_endpoint = format!("http://{upstream}/new/v1");
    replace(&mut desktop.window, "Display name", "Renamed Coder");
    replace(&mut desktop.window, "Endpoint URL", &edited_endpoint);
    replace(&mut desktop.window, "Upstream model ID", "vendor/new");

    desktop.click("Test connection");
    desktop.wait_for("Connection works. The model answered the test request.");
    assert_eq!(
        requests.recv_timeout(Duration::from_secs(60)).unwrap(),
        (
            "POST /new/v1/chat/completions HTTP/1.1".to_owned(),
            Some(format!("Bearer {key}"))
        )
    );

    desktop.click("Save changes");
    desktop.wait_for("Renamed Coder was updated. Changes apply from the next turn.");
    let saved = runtime
        .block_on(orchestration.list_custom_models())
        .unwrap();
    assert_eq!(
        saved,
        [SavedCustomModel {
            id: "team-coder".into(),
            settings: CustomModelSettings {
                name: "Renamed Coder".into(),
                model: "vendor/new".into(),
                endpoint: format!("{edited_endpoint}/"),
                protocol: ModelProtocol::OpenAi,
                anthropic_bearer: false,
                context_tokens: 32768,
                output_tokens: 4096,
                reasoning: CustomReasoning::default(),
            },
            has_api_key: true,
        }]
    );
    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.path().join("custom-models.json")).unwrap())
            .unwrap();
    assert_eq!(file[0]["api_key"], key);

    desktop.click("Done");
    desktop
        .window
        .get_by_role_and_label(Role::Button, "Custom models")
        .click();
    desktop.draw();
    desktop.wait_for("Edit Renamed Coder");
    assert!(
        desktop.window.state().model.errors.is_empty(),
        "{:?}",
        desktop.window.state().model.errors
    );
    assert!(requests.try_recv().is_err(), "saving made no model request");
}
