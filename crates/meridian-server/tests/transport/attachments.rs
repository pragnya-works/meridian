use super::{TestSocket, read_envelope, selection};
use futures_util::SinkExt;
use meridian_core::domain::{InteractionMode, RuntimeMode};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_provider::{ProviderRegistry, ReplayProvider};
use meridian_server::transport::{ServerEnvelope, TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn attachment_rpc_rejects_bad_batches_and_commits_a_full_batch_once() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use meridian_server::attachments::{MAX_FILE_BYTES, MAX_FILES, MAX_MESSAGE_BYTES};
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    timeout(Duration::from_secs(20), async {
        let store = Store::open_in_memory().await.unwrap();
        let mut providers = ProviderRegistry::default();
        providers.register(Arc::new(ReplayProvider::default()));
        let runtime = Runtime::new(store.clone(), providers).await.unwrap();
        let project_id = ProjectId::new();
        let thread_id = ThreadId::new();
        let limit_thread_id = ThreadId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Attachments".into(),
                workspace_root: std::env::temp_dir().display().to_string(),
            })
            .await
            .unwrap();
        for (thread_id, title) in [
            (thread_id.clone(), "Upload validation"),
            (limit_thread_id.clone(), "Upload size limit"),
        ] {
            runtime
                .create_thread(CreateThreadInput {
                    project_id: project_id.clone(),
                    thread_id,
                    title: title.into(),
                    model_selection: selection(),
                    runtime_mode: RuntimeMode::FullAccess,
                    interaction_mode: InteractionMode::Default,
                    branch: None,
                    worktree_path: None,
                    worktree_isolation: false,
                    initial_message: None,
                })
                .await
                .unwrap();
        }
        let server = serve(
            runtime.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("test-token".into()),
            },
        )
        .await
        .unwrap();
        let mut request = format!("ws://{}/ws", server.local_addr())
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("authorization", "Bearer test-token".parse().unwrap());
        let (mut socket, _) = connect_async(request).await.unwrap();
        let send = |thread_id: &ThreadId, message_id: &str, id: &str, files: Value| {
            let params = json!({"id":id,"method":"message.dispatch-with-attachments","params":{
                "thread_id":thread_id, "message_id":message_id, "text":"", "attachments":files,
            }});
            Message::Text(params.to_string().into())
        };
        let reply = async |socket: &mut TestSocket, expected_id: &str| {
            loop {
                if let ServerEnvelope::Response { id, result, error } = read_envelope(socket).await
                    && id == expected_id
                {
                    break (result, error);
                }
            }
        };
        let upload =
            |name: &str, data: &[u8]| json!({"name":name,"data_base64":STANDARD.encode(data)});
        for (files, reason) in [
            (
                json!([upload("../secret.txt", b"test")]),
                "plain file names",
            ),
            (json!([upload("clip.MP4", b"test")]), "Video"),
            (
                json!([upload("renamed.txt", b"RIFF\x10\x00\x00\x00AVI LIST")]),
                "Video",
            ),
            (json!([{"name":"bad.bin","data_base64":"%%%"}]), "base64"),
            (json!(vec![upload("empty", b""); MAX_FILES + 1]), "Up to 8"),
        ] {
            socket
                .send(send(&thread_id, "msg_attachment-test", "bad", files))
                .await
                .unwrap();
            let (result, error) = reply(&mut socket, "bad").await;
            assert!(result.is_none());
            assert!(error.unwrap().message.contains(reason), "{reason}");
        }
        assert!(
            runtime
                .load_thread(thread_id.clone())
                .await
                .unwrap()
                .messages
                .is_empty()
        );

        let first = b"first small payload";
        let second = b"second small payload";
        let batch = || json!([upload("first.bin", first), upload("second.bin", second)]);
        for (id, duplicate) in [("accepted", false), ("retry", true)] {
            socket
                .send(send(&thread_id, "msg_attachment-test", id, batch()))
                .await
                .unwrap();
            let (result, error) = reply(&mut socket, id).await;
            assert_eq!(error, None);
            assert_eq!(result.unwrap()["duplicate"], duplicate);
        }
        socket
            .send(send(
                &thread_id,
                "msg_attachment-test",
                "conflict",
                json!([upload("first.bin", b"changed")]),
            ))
            .await
            .unwrap();
        let (_, error) = reply(&mut socket, "conflict").await;
        assert!(
            error
                .unwrap()
                .message
                .contains("message ID is already in use")
        );
        let message_id = MessageId::parse("msg_attachment-test").unwrap();
        assert_eq!(
            store.attachment_bytes(message_id.clone(), 0).await.unwrap(),
            first
        );
        assert_eq!(store.attachment_bytes(message_id, 1).await.unwrap(), second);
        let base = format!(
            "http://{}/attachments?message_id=msg_attachment-test",
            server.local_addr()
        );
        let http = reqwest::Client::new();
        let request = |index| http.get(format!("{base}&index={index}"));
        assert_eq!(request(0).send().await.unwrap().status(), 401);
        assert_eq!(
            request(2)
                .bearer_auth("test-token")
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        let response = request(0).bearer_auth("test-token").send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(
            response.headers()["content-type"],
            "application/octet-stream"
        );
        assert_eq!(response.bytes().await.unwrap().as_ref(), first);
        assert_eq!(runtime.load_thread(thread_id).await.unwrap().runs.len(), 1);

        let rest_len = MAX_MESSAGE_BYTES - MAX_FILE_BYTES;
        let large = vec![0; MAX_FILE_BYTES];
        let rest = vec![0; rest_len];
        socket
            .send(send(
                &limit_thread_id,
                "msg_attachment-limit",
                "limit",
                json!([
                    {"name":"limit-first.bin","data_base64":STANDARD.encode(&large)},
                    {"name":"limit-second.bin","data_base64":STANDARD.encode(&rest)},
                ]),
            ))
            .await
            .unwrap();
        let (result, error) = reply(&mut socket, "limit").await;
        assert_eq!(error, None);
        assert_eq!(result.unwrap()["duplicate"], false);
        let limit_message_id = MessageId::parse("msg_attachment-limit").unwrap();
        for (index, expected) in [(0, &large), (1, &rest)] {
            let bytes = store
                .attachment_bytes(limit_message_id.clone(), index)
                .await
                .unwrap();
            assert_eq!(&bytes, expected);
        }
        assert_eq!(
            runtime
                .load_thread(limit_thread_id)
                .await
                .unwrap()
                .runs
                .len(),
            1
        );
        let events = serde_json::to_string(&runtime.events_after(0, 100).await.unwrap()).unwrap();
        assert!(!events.contains("data_base64"));
        assert!(events.len() < 64 * 1024);
        socket.close(None).await.unwrap();
        server.shutdown().await.unwrap();
    })
    .await
    .expect("attachment RPC deadline");
}
