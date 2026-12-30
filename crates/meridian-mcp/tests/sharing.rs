#![cfg(unix)]

use meridian_core::domain::RuntimeMode;
use meridian_mcp::sharing::{self, Host, Link, Server, SharingError, Tenure};
use meridian_provider::{
    ProviderCapabilities, ProviderDescriptor, ProviderDriver, ProviderError, ProviderEvent,
    ProviderRegistry, ProviderTurnRequest,
};
use meridian_server::Runtime;
use meridian_store::Store;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, duplex};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio::sync::{Notify, mpsc};
use tokio::task::{JoinHandle, LocalSet, spawn_local};
use tokio::time::timeout;

const ACCESS: RuntimeMode = RuntimeMode::ApprovalRequired;
const DEADLINE: Duration = Duration::from_secs(60);

#[derive(Default)]
struct HeldProvider {
    started: Notify,
}

#[async_trait::async_trait]
impl ProviderDriver for HeldProvider {
    fn instance_id(&self) -> &str {
        "held"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "held".into(),
            display_name: "Held".into(),
            driver: "test".into(),
            capabilities: ProviderCapabilities::default(),
        }
    }

    async fn start_turn(
        &self,
        _request: ProviderTurnRequest,
        _events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        self.started.notify_one();
        std::future::pending().await
    }
}

async fn host(data_dir: &Path, provider: Arc<HeldProvider>) -> (Runtime, JoinHandle<()>) {
    let mut providers = ProviderRegistry::default();
    providers.register(provider);
    let store = Store::open_in_memory().await.unwrap();
    let runtime = Runtime::new(store, providers).await.unwrap();
    let host = Host::bind(data_dir, runtime.clone(), Tenure::Interim)
        .await
        .unwrap();
    let running = tokio::spawn(async move { host.run().await.unwrap() });
    (runtime, running)
}

struct Client {
    writer: DuplexStream,
    lines: Lines<BufReader<DuplexStream>>,
}

impl Client {
    async fn connect(data_dir: &Path) -> Self {
        let (writer, input) = duplex(64 * 1024);
        let (output, reader) = duplex(64 * 1024);
        let data_dir = data_dir.to_owned();
        let link = open(&data_dir).await.unwrap();
        spawn_local(async move {
            let connect = async || open(&data_dir).await;
            sharing::relay(input, output, link, connect).await.unwrap();
        });
        Self {
            writer,
            lines: BufReader::new(reader).lines(),
        }
    }

    async fn ask(&mut self, method: &str, params: Value) -> Value {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let line = format!("{message}\n");
        self.writer.write_all(line.as_bytes()).await.unwrap();
        let answer = timeout(DEADLINE, self.lines.next_line()).await.unwrap();
        serde_json::from_str(&answer.unwrap().unwrap()).unwrap()
    }

    async fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let params = json!({"name": name, "arguments": arguments});
        let result = &self.ask("tools/call", params).await["result"];
        assert_ne!(result["isError"], true, "{name} failed: {result}");
        result["structuredContent"].clone()
    }

    async fn start_work(&mut self, provider: &HeldProvider) -> Value {
        let project = json!({"title": "Held", "workspaceRoot": "/tmp/meridian-held"});
        let project = self.tool("meridian_project_create", project).await;
        let thread = json!({"projectId": project["projectId"], "title": "Held", "providerInstanceId": "held"});
        let thread = self.tool("meridian_thread_create", thread).await;
        let message = json!({"threadId": thread["threadId"], "text": "Go"});
        self.tool("meridian_message_send", message).await;
        timeout(DEADLINE, provider.started.notified())
            .await
            .unwrap();
        thread
    }
}

async fn ticket_status(server: &Server, auth_token: &str) -> Option<u16> {
    let address = server.url.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(address).await.ok()?;
    let request = format!(
        "POST /auth/tickets HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {auth_token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut lines = BufReader::new(stream).lines();
    let status = timeout(DEADLINE, lines.next_line()).await.unwrap();
    let status = status.unwrap().unwrap();
    status.split(' ').nth(1)?.parse().ok()
}

async fn open(data_dir: &Path) -> Result<Link, String> {
    let link = sharing::connect(data_dir, ACCESS).await;
    link.map_err(|error| error.to_string())?
        .ok_or_else(|| "nobody owns the database".to_owned())
}

#[tokio::test]
async fn a_host_keeps_the_database_while_an_agent_works() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let provider = Arc::new(HeldProvider::default());
            let (_runtime, running) = host(dir.path(), provider.clone()).await;
            let mut client = Client::connect(dir.path()).await;
            let thread = client.start_work(&provider).await;

            let refused = sharing::take_over(dir.path()).await;
            assert!(
                matches!(&refused, Err(SharingError::Refused(why)) if why.contains("still working"))
            );
            client
                .tool(
                    "meridian_thread_read",
                    json!({"threadId": thread["threadId"]}),
                )
                .await;

            assert!(!running.is_finished());
        })
        .await;
}

#[tokio::test]
async fn a_host_lends_its_runtime_to_the_desktop_while_an_agent_works() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let provider = Arc::new(HeldProvider::default());
            let (_runtime, running) = host(dir.path(), provider.clone()).await;
            let mut client = Client::connect(dir.path()).await;
            let thread = client.start_work(&provider).await;

            let desktop = UnixStream::connect(dir.path().join("mcp.sock")).await;
            let mut desktop = BufReader::new(desktop.unwrap());
            let hello = b"{\"want\":\"database\",\"attach\":true}\n";
            desktop.write_all(hello).await.unwrap();
            let mut welcome = String::new();
            let read = timeout(DEADLINE, desktop.read_line(&mut welcome)).await;
            read.unwrap().unwrap();
            let mut welcome: Value = serde_json::from_str(&welcome).unwrap();
            let server: Server = serde_json::from_value(welcome["server"].take()).unwrap();
            let token = &server.auth_token;
            assert_eq!(ticket_status(&server, token).await, Some(200));
            assert_eq!(ticket_status(&server, "guess").await, Some(401));
            let read = json!({"threadId": thread["threadId"]});
            client.tool("meridian_thread_read", read).await;

            for second in [
                sharing::take_over(dir.path()).await,
                sharing::take_over_or_attach(dir.path()).await.map(|_| ()),
            ] {
                assert!(
                    matches!(&second, Err(SharingError::Refused(why)) if why.contains("already open")),
                );
            }

            desktop.shutdown().await.unwrap();
            let hung_up = timeout(DEADLINE, desktop.read_line(&mut String::new())).await;
            assert_eq!(hung_up.unwrap().unwrap(), 0);
            let again = sharing::take_over_or_attach(dir.path()).await;
            let again = again.unwrap().expect("the host is at work");
            assert_ne!(again.server.auth_token, server.auth_token);
            assert_eq!(ticket_status(&server, token).await, None);
            assert!(!running.is_finished());
        })
        .await;
}

#[tokio::test]
async fn an_idle_host_gives_the_desktop_the_database_itself() {
    let dir = tempfile::tempdir().unwrap();
    let (_runtime, running) = host(dir.path(), Arc::default()).await;
    let _client = open(dir.path()).await.unwrap();
    let desktop = timeout(DEADLINE, sharing::take_over_or_attach(dir.path())).await;
    assert!(desktop.unwrap().unwrap().is_none());
    timeout(DEADLINE, running).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_path_too_long_for_a_socket_has_no_owner_to_ask() {
    let dir = tempfile::tempdir().unwrap();
    let deep = dir.path().join("d".repeat(120));
    std::fs::create_dir(&deep).unwrap();
    assert!(sharing::can_share(dir.path()) && !sharing::can_share(&deep));
    assert!(matches!(sharing::connect(&deep, ACCESS).await, Ok(None)));
    sharing::take_over(&deep).await.unwrap();
}

#[tokio::test]
async fn an_idle_host_gives_the_database_up_despite_its_clients() {
    let dir = tempfile::tempdir().unwrap();
    let (_runtime, running) = host(dir.path(), Arc::default()).await;
    let _client = open(dir.path()).await.unwrap();
    let taken = timeout(DEADLINE, sharing::take_over(dir.path())).await;
    taken.unwrap().unwrap();
    timeout(DEADLINE, running).await.unwrap().unwrap();
    assert!(!dir.path().join("mcp.sock").exists());
}

#[tokio::test]
async fn a_host_that_nobody_uses_quits() {
    let dir = tempfile::tempdir().unwrap();
    let (_runtime, running) = host(dir.path(), Arc::default()).await;
    drop(open(dir.path()).await.unwrap());
    timeout(DEADLINE, running).await.unwrap().unwrap();
    assert!(matches!(
        sharing::connect(dir.path(), ACCESS).await,
        Ok(None)
    ));
    sharing::take_over(dir.path()).await.unwrap();
}

#[tokio::test]
async fn clients_that_want_something_else_are_turned_away() {
    let dir = tempfile::tempdir().unwrap();
    let (_runtime, _running) = host(dir.path(), Arc::default()).await;
    let socket = dir.path().join("mcp.sock");
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    for hello in [
        r#"{"want":"everything"}"#,
        r#"{"want":"tools"}"#,
        r#"{"want":"tools","maxAccess":"root"}"#,
        "not json",
    ] {
        let mut stream = UnixStream::connect(&socket).await.unwrap();
        let tools = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let said = format!("{hello}\n{tools}\n");
        stream.write_all(said.as_bytes()).await.unwrap();
        let mut lines = BufReader::new(stream).lines();
        let reply = timeout(DEADLINE, lines.next_line()).await.unwrap();
        let reply: Value = serde_json::from_str(&reply.unwrap().unwrap()).unwrap();
        assert!(reply["error"].is_string(), "{hello} got {reply}");
        let more = timeout(DEADLINE, lines.next_line()).await.unwrap();
        assert!(!matches!(more, Ok(Some(_))), "{hello} was let in");
    }
}

#[tokio::test]
async fn a_request_that_the_owner_took_with_it_is_not_repeated() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let listener = UnixListener::bind(dir.path().join("mcp.sock")).unwrap();
            let owner = tokio::spawn(async move {
                let mut received = Vec::new();
                for answers in [false, true] {
                    let (stream, _) = listener.accept().await.unwrap();
                    let (reader, mut writer) = stream.into_split();
                    let mut lines = BufReader::new(reader).lines();
                    lines.next_line().await.unwrap().unwrap();
                    writer.write_all(b"{}\n").await.unwrap();
                    let request = lines.next_line().await.unwrap().unwrap();
                    let request: Value = serde_json::from_str(&request).unwrap();
                    received.push(request["method"].clone());
                    if answers {
                        let answer = json!({"jsonrpc": "2.0", "id": 1, "result": "here"});
                        let line = format!("{answer}\n");
                        writer.write_all(line.as_bytes()).await.unwrap();
                    }
                }
                received
            });

            let mut client = Client::connect(dir.path()).await;
            let lost = client.ask("first", json!({})).await;
            let why = lost["error"]["message"].as_str().unwrap();
            assert!(why.contains("may have taken effect"), "{why}");
            assert_eq!(client.ask("second", json!({})).await["result"], "here");
            assert_eq!(owner.await.unwrap(), ["first", "second"]);
        })
        .await;
}

#[tokio::test]
async fn a_thread_larger_than_the_request_limit_is_read_back_through_the_relay() {
    const MESSAGES: usize = 3;
    const MESSAGE_BYTES: usize = 3 * 1024 * 1024;
    const REQUEST_LIMIT: usize = 16 * 1024 * 1024;
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let provider = Arc::new(HeldProvider::default());
            let (_runtime, running) = host(dir.path(), provider.clone()).await;
            let mut client = Client::connect(dir.path()).await;
            let thread = client.start_work(&provider).await;
            let thread_id = thread["threadId"].clone();
            for _ in 0..MESSAGES {
                let text = "x".repeat(MESSAGE_BYTES);
                let message = json!({"threadId": thread_id, "text": text});
                client.tool("meridian_message_send", message).await;
            }

            let read = json!({"threadId": thread_id});
            let state = client.tool("meridian_thread_read", read).await;

            let bytes = state.to_string().len();
            assert!(bytes > MESSAGES * MESSAGE_BYTES);
            assert!(
                2 * bytes > REQUEST_LIMIT,
                "the reply carries the thread twice"
            );
            assert!(!running.is_finished());
        })
        .await;
}
