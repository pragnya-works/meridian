use super::*;
use meridian_core::domain::{TurnItemKind, TurnItemStatus};
use meridian_provider::OutputLimit;

#[tokio::test]
async fn what_is_asked_of_the_agent_itself_reaches_it() {
    let stage = Stage::new().await;
    let driver = stage.delegation.wrap(stage.played.clone());
    assert_eq!(driver.instance_id(), "played");
    assert_eq!(driver.descriptor(), stage.played.descriptor());
    let models = driver.list_models("/work").await.unwrap();
    assert_eq!(models, stage.played.list_models("/work").await.unwrap());
    let prompt = IsolatedPrompt {
        thread: request().thread,
        prompt: "name this".to_owned(),
        limit: OutputLimit::Line,
    };
    let answer = driver.answer_isolated_prompt(prompt).await.unwrap();
    assert_eq!(answer.as_deref(), Some("answer to name this"));
    let thread_id = ThreadId::new();
    driver.close_thread(thread_id.clone()).await.unwrap();
    assert_eq!(stage.played.heard(), [format!("close {thread_id}")]);
}

fn helper(prompted: &Prompted, title: &str) -> ProviderEvent {
    ProviderEvent::TurnItemUpdate {
        thread_id: prompted.request.thread.id.clone(),
        run_id: prompted.request.run.id.clone(),
        item_id: TurnItemId::new(),
        parent_item_id: None,
        kind: TurnItemKind::ToolCall,
        status: TurnItemStatus::Streaming,
        title: Some(title.to_owned()),
        text: None,
        payload: None,
        append_text: false,
    }
}

#[tokio::test]
async fn a_sub_agents_own_helper_is_stopped_and_told_through_its_session() {
    let mut stage = Stage::new().await;
    let (mut running, agent) = stage.begin().await;
    stage.delegate(&running.holder, "look").await.unwrap();
    let child = stage.prompted().await;
    for (prompted, title) in [(&child, "below child"), (&agent, "below agent")] {
        prompted.send(helper(prompted, title)).await;
        let launch = running.row(title).await;
        assert_eq!(running.stopped(&launch).await, SteerDelivery::Accepted);
        assert_eq!(running.told(&launch).await, SteerDelivery::Accepted);
        let at = format!(
            "{launch} in {} {}",
            prompted.request.thread.id, prompted.request.run.id
        );
        assert_eq!(
            stage.played.heard(),
            [format!("stop {at}"), format!("tell {at}: use blue")]
        );
    }
}

#[tokio::test]
async fn a_message_to_a_waiting_sub_agent_goes_with_its_task() {
    let mut stage = Stage::new().await;
    let (mut running, _agent) = stage.begin().await;
    let mut working = Vec::new();
    for _ in 0..RUNNING_AT_DEPTH[0] {
        stage.delegate(&running.holder, "look").await.unwrap();
        working.push(stage.prompted().await);
    }
    stage.delegate(&running.holder, "wait").await.unwrap();
    let waiting = running.row("wait").await;
    let mut told = std::pin::pin!(running.told(&waiting));
    assert!(futures_util::poll!(&mut told).is_pending());

    working.remove(0).finish(TerminalRunStatus::Completed).await;
    let started = stage.prompted().await;
    let text = &started.request.prompt.text;
    assert!(text.starts_with("wait") && text.ends_with("result.)\n\nuse blue"));
    started.start().await;
    assert_eq!(told.await, SteerDelivery::Accepted);
}

#[tokio::test]
async fn a_sub_agent_being_stopped_is_told_nothing() {
    let mut stage = Stage::new().await;
    let (mut running, _agent) = stage.begin().await;
    stage.delegate(&running.holder, "look").await.unwrap();
    let child = stage.prompted().await;
    let launch = running.row("look").await;
    assert_eq!(running.stopped(&launch).await, SteerDelivery::Accepted);
    assert_eq!(running.told(&launch).await, SteerDelivery::Unavailable);
    let steered = |heard: &String| heard.starts_with("steer");
    assert!(!stage.played.heard().iter().any(steered));
    child.finish(TerminalRunStatus::Cancelled).await;
}
