use super::*;

fn token(server: &Value) -> &str {
    let env = server["env"].as_array().unwrap();
    let pair = env.iter().find(|pair| pair["name"] == TOKEN_VAR).unwrap();
    pair["value"].as_str().unwrap()
}

#[tokio::test]
async fn an_agents_token_ends_with_its_session_and_leaves_the_next_agents_alone() {
    let delegation = Stage::new().await.delegation;
    let thread_id = ThreadId::new();
    let [first, second] = ["first", "second"].map(|agent| Holder {
        thread_id: thread_id.clone(),
        agent: agent.to_owned(),
    });
    let given = delegation.tool_server(&first);
    let (old, new) = (token(&given), delegation.tool_server(&second));
    assert_eq!(token(&delegation.tool_server(&first)), old);
    assert_eq!(delegation.holder(old).as_ref(), Some(&first));

    delegation.revoke(&first);
    assert_eq!(delegation.holder(old), None);
    assert_eq!(delegation.holder(token(&new)).as_ref(), Some(&second));
    assert_ne!(token(&delegation.tool_server(&first)), old);
}

#[tokio::test]
async fn an_agent_whose_reply_ended_can_start_nothing_more() {
    let mut stage = Stage::new().await;
    let (mut running, agent) = stage.begin().await;
    let holder = running.holder.clone();
    stage.delegate(&holder, "look").await.unwrap();
    let child = stage.prompted().await;
    child.finish(TerminalRunStatus::Completed).await;
    agent.finish(TerminalRunStatus::Completed).await;
    let agent = stage.prompted().await;
    assert!(
        agent
            .request
            .prompt
            .text
            .contains("sub-agents of yours have finished")
    );
    agent.finish(TerminalRunStatus::Completed).await;
    running.ended().await.unwrap();
    assert_eq!(
        stage.delegate(&holder, "late").await.unwrap_err(),
        "Sub-agents can only be used while Meridian is running your turn."
    );
}
