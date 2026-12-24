//! `meridian mcp` as separate processes that share one data directory with
//! each other and with a running Meridian.

#![cfg(unix)]

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::{Duration, timeout};

const DEADLINE: Duration = Duration::from_secs(30);

fn meridian(data_dir: &Path, command: &str) -> Command {
    let mut meridian = Command::new(env!("CARGO_BIN_EXE_meridian"));
    meridian
        .arg(command)
        .arg("--data-dir")
        .arg(data_dir)
        .env("MERIDIAN_CHECKPOINTS", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    meridian
}

/// Starts `meridian serve`, which owns the database just as the desktop does.
async fn serve(data_dir: &Path) -> Child {
    let mut server = meridian(data_dir, "serve")
        .args(["--bind", "127.0.0.1:0"])
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let line = timeout(DEADLINE, lines.next_line()).await.unwrap().unwrap();
    if let Some(line) = line {
        assert!(line.contains("listening"), "{line}");
        // Keep reading, so later output does not fail.
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    }
    server
}

async fn quit(mut server: Child) {
    let pid = server.id().unwrap().to_string();
    let sent = Command::new("kill").args(["-INT", &pid]).status().await;
    assert!(sent.unwrap().success());
    assert!(
        timeout(DEADLINE, server.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

struct Client {
    process: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

impl Client {
    async fn start(data_dir: &Path, options: &[&str]) -> Self {
        let mut process = meridian(data_dir, "mcp").args(options).spawn().unwrap();
        let mut client = Self {
            input: process.stdin.take().unwrap(),
            output: BufReader::new(process.stdout.take().unwrap()).lines(),
            process,
        };
        let hello = client.send("initialize", json!({})).await;
        assert_eq!(hello["result"]["serverInfo"]["name"], "meridian");
        client
    }

    async fn send(&mut self, method: &str, params: Value) -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        self.write(&format!("{request}\n")).await;
        self.read().await
    }

    async fn write(&mut self, text: &str) {
        self.input.write_all(text.as_bytes()).await.unwrap();
    }

    async fn read(&mut self) -> Value {
        let line = timeout(DEADLINE, self.output.next_line()).await.unwrap();
        serde_json::from_str(&line.unwrap().expect("the client quit")).unwrap()
    }

    async fn call(&mut self, tool: &str, arguments: Value) -> Result<Value, String> {
        let reply = self
            .send("tools/call", json!({"name": tool, "arguments": arguments}))
            .await;
        let result = &reply["result"];
        if result["isError"] == true || !reply["error"].is_null() {
            return Err(reply.to_string());
        }
        Ok(result["structuredContent"].clone())
    }

    async fn new_thread(&mut self, title: &str) -> Value {
        let project = json!({"title": title, "workspaceRoot": "/tmp"});
        let project = self.call("meridian_project_create", project).await.unwrap();
        let thread = json!({"projectId": project["projectId"], "title": title});
        let thread = self.call("meridian_thread_create", thread).await.unwrap();
        thread["threadId"].clone()
    }

    async fn titles(&mut self) -> Vec<String> {
        let threads = self.call("meridian_thread_list", json!({})).await.unwrap();
        let threads = threads["threads"].as_array().unwrap().clone();
        let title = |thread: &Value| thread["title"].as_str().unwrap().to_owned();
        let mut titles = threads.iter().map(title).collect::<Vec<_>>();
        titles.sort();
        titles
    }

    async fn leave(mut self) {
        drop(self.input);
        let status = timeout(DEADLINE, self.process.wait()).await.unwrap();
        assert!(status.unwrap().success());
    }
}

#[tokio::test]
async fn clients_work_while_meridian_is_open() {
    let data = tempfile::tempdir().unwrap();
    let server = serve(data.path()).await;
    let socket = data.path().join("mcp.sock");
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let mut one = Client::start(data.path(), &[]).await;
    let mut two = Client::start(data.path(), &[]).await;
    let thread = one.new_thread("Shared").await;
    let message = json!({"threadId": thread, "text": "hello", "wait": true});
    let sent = one.call("meridian_message_send", message).await.unwrap();
    assert_eq!(sent["completed"], true);
    let seen = two
        .call("meridian_thread_read", json!({"threadId": thread}))
        .await
        .unwrap();
    assert_eq!(seen["runs"][0]["status"], "completed");
    one.leave().await;
    assert_eq!(two.titles().await, ["Shared"]);

    // The client goes on by itself when Meridian quits.
    quit(server).await;
    two.new_thread("Alone").await;
    assert_eq!(two.titles().await, ["Alone", "Shared"]);
    two.leave().await;
}

#[tokio::test]
async fn meridian_opens_while_a_client_is_connected() {
    let data = tempfile::tempdir().unwrap();
    let mut client = Client::start(data.path(), &[]).await;
    client.new_thread("Before").await;

    let mut server = serve(data.path()).await;
    client.new_thread("After").await;
    assert_eq!(client.titles().await, ["After", "Before"]);

    // A second Meridian is still refused, and says why.
    let mut second = meridian(data.path(), "serve").spawn().unwrap();
    let mut error = String::new();
    let mut stderr = second.stderr.take().unwrap();
    timeout(DEADLINE, stderr.read_to_string(&mut error))
        .await
        .unwrap()
        .unwrap();
    assert!(!second.wait().await.unwrap().success());
    assert!(error.contains("already open"), "{error}");

    // A crash leaves the socket behind; the next owner replaces it.
    server.kill().await.unwrap();
    assert!(data.path().join("mcp.sock").exists());
    assert_eq!(client.titles().await, ["After", "Before"]);
    client.leave().await;
}

#[tokio::test]
async fn clients_share_a_host_that_outlives_the_one_that_started_it() {
    let data = tempfile::tempdir().unwrap();
    // Started at once, so that they race to become the owner.
    let (mut one, mut two) = tokio::join!(
        Client::start(data.path(), &[]),
        Client::start(data.path(), &[])
    );
    one.new_thread("One").await;
    two.new_thread("Two").await;
    assert_eq!(one.titles().await, ["One", "Two"]);
    one.leave().await;
    assert_eq!(two.titles().await, ["One", "Two"]);
    two.leave().await;
}

#[tokio::test]
async fn a_client_owns_a_database_whose_path_no_socket_fits() {
    let data = tempfile::tempdir().unwrap();
    let deep = data.path().join("d".repeat(120));
    let mut client = Client::start(&deep, &[]).await;
    client.new_thread("Deep").await;
    client.leave().await;

    // Meridian opens there too, only without MCP clients beside it.
    let server = serve(&deep).await;
    let refused = timeout(DEADLINE, meridian(&deep, "mcp").output()).await;
    assert!(!refused.unwrap().unwrap().status.success());
    quit(server).await;
    let mut client = Client::start(&deep, &[]).await;
    assert_eq!(client.titles().await, ["Deep"]);
    client.leave().await;
}

#[tokio::test]
async fn a_client_cannot_exceed_the_access_it_was_given() {
    let data = tempfile::tempdir().unwrap();
    let server = serve(data.path()).await;
    let mut limited = Client::start(data.path(), &[]).await;
    let mut full = Client::start(data.path(), &["--max-access", "full-access"]).await;

    let modes = |tools: &Value| {
        let tools = tools["result"]["tools"].as_array().unwrap().clone();
        let create = tools
            .iter()
            .find(|tool| tool["name"] == "meridian_thread_create");
        create.unwrap()["inputSchema"]["properties"]["runtimeMode"]["enum"].clone()
    };
    let listed = limited.send("tools/list", json!({})).await;
    assert_eq!(modes(&listed), json!(["approval-required"]));
    let listed = full.send("tools/list", json!({})).await;
    assert_eq!(modes(&listed).as_array().unwrap().len(), 4);

    let project = json!({"title": "Access", "workspaceRoot": "/tmp"});
    let project = limited
        .call("meridian_project_create", project)
        .await
        .unwrap();
    let thread =
        |mode: Value| json!({"projectId": project["projectId"], "title": "T", "runtimeMode": mode});
    let own = limited
        .call("meridian_thread_create", thread(Value::Null))
        .await
        .unwrap();
    assert_eq!(own["runtimeMode"], "approval-required");
    for mode in ["auto-accept-edits", "auto", "full-access", "root"] {
        let refused = limited
            .call("meridian_thread_create", thread(json!(mode)))
            .await;
        assert!(refused.is_err(), "{mode}");
    }
    let lower = full
        .call("meridian_thread_create", thread(json!("auto")))
        .await;
    assert_eq!(lower.unwrap()["runtimeMode"], "auto");
    let free = full
        .call("meridian_thread_create", thread(Value::Null))
        .await
        .unwrap();
    assert_eq!(free["runtimeMode"], "full-access");

    // Nor can it put a freer thread to work. It may read and stop one.
    let id = &free["threadId"];
    let run = json!("run_00000000000000000000000000000000");
    for (tool, arguments) in [
        (
            "meridian_message_send",
            json!({"threadId": id, "text": "go"}),
        ),
        (
            "meridian_message_steer",
            json!({"threadId": id, "runId": run, "text": "go"}),
        ),
        (
            "meridian_queue_steer",
            json!({"threadId": id, "runId": run, "targetRunId": run}),
        ),
        (
            "meridian_queue_edit",
            json!({"threadId": id, "runId": run, "text": "go"}),
        ),
        ("meridian_queue_resume", json!({"threadId": id})),
    ] {
        let refused = limited.call(tool, arguments).await.unwrap_err();
        assert!(
            refused.contains("above this connection's limit"),
            "{tool}: {refused}"
        );
    }
    let read = limited
        .call("meridian_thread_read", json!({"threadId": id}))
        .await;
    let read = read.unwrap();
    assert_eq!(read["thread"]["id"], *id);
    assert!(read.get("runs").is_none(), "nothing was started: {read}");
    limited.leave().await;
    full.leave().await;
    quit(server).await;
    assert!(!data.path().join("mcp.sock").exists());
}

#[tokio::test]
async fn bad_input_and_a_bad_setup_are_reported() {
    let data = tempfile::tempdir().unwrap();
    let mut client = Client::start(data.path(), &[]).await;
    client.write("not json\n\n").await;
    assert_eq!(client.read().await["error"]["code"], -32700);
    // A notification gets no answer, so the next answer is for the ping.
    client
        .write("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await;
    assert_eq!(client.send("ping", json!({})).await["result"], json!({}));
    assert_eq!(
        client.send("nope", json!({})).await["error"]["code"],
        -32601
    );
    client.leave().await;

    let data = tempfile::tempdir().unwrap();
    std::fs::write(data.path().join("providers.json"), "{").unwrap();
    let failed = meridian(data.path(), "mcp").output();
    let failed = timeout(DEADLINE, failed).await.unwrap().unwrap();
    assert!(!failed.status.success());
    let error = String::from_utf8(failed.stderr).unwrap();
    assert!(error.contains("providers.json"), "{error}");
    assert!(failed.stdout.is_empty(), "standard output is for MCP only");
}
