use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use meridian_core::ids::ThreadId;
use meridian_server::terminal::{
    TerminalError, TerminalEvent, TerminalInput, TerminalResizeInput, TerminalService,
};
use std::time::Duration;

fn input(thread_id: &ThreadId, text: &str) -> TerminalInput {
    TerminalInput {
        thread_id: thread_id.clone(),
        data: BASE64.encode(text),
    }
}

async fn output_until(
    events: &mut tokio::sync::broadcast::Receiver<TerminalEvent>,
    needle: &str,
) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut output = String::new();
    while !output.contains(needle) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for {needle}; got {output:?}"
        );
        let event = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("terminal event deadline")
            .expect("terminal event channel");
        if let TerminalEvent::Output { data, .. } = event {
            output.push_str(&String::from_utf8_lossy(&BASE64.decode(data).unwrap()));
        }
    }
    output
}

#[tokio::test]
async fn a_terminal_runs_commands_in_its_workspace() {
    let service = TerminalService::default();
    let mut events = service.subscribe();
    let thread_id = ThreadId::new();
    let cwd = std::env::current_dir().unwrap();
    let snapshot = service
        .open(thread_id.clone(), 24, 80, cwd.to_str().unwrap())
        .expect("open terminal");
    assert!(snapshot.running);

    let marker = "meridian-terminal-proof";
    service
        .input(&input(&thread_id, &format!("printf '{marker}\\n'\n")))
        .expect("write command");
    let output = output_until(&mut events, marker).await;
    assert!(output.contains(marker));

    service
        .input(&input(&thread_id, "exit\n"))
        .expect("write exit");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for shell exit");
        let event = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("terminal event deadline")
            .expect("terminal event channel");
        if matches!(event, TerminalEvent::Exit { .. }) {
            break;
        }
    }
}

#[tokio::test]
async fn a_terminal_resizes_and_reports_bad_input_without_killing_the_session() {
    let service = TerminalService::default();
    let thread_id = ThreadId::new();
    let cwd = std::env::current_dir().unwrap();
    service
        .open(thread_id.clone(), 24, 80, cwd.to_str().unwrap())
        .expect("open terminal");
    service
        .resize(&TerminalResizeInput {
            thread_id: thread_id.clone(),
            rows: 30,
            cols: 100,
        })
        .expect("resize terminal");
    assert!(matches!(
        service.input(&TerminalInput {
            thread_id: thread_id.clone(),
            data: "not base64".into(),
        }),
        Err(TerminalError::InvalidInputEncoding)
    ));
    service.close(&thread_id).expect("close terminal");
    assert!(matches!(
        service.input(&input(&thread_id, "echo nope\n")),
        Err(TerminalError::SessionMissing)
    ));
}
