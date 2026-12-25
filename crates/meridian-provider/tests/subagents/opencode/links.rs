use super::super::control::during;
use super::super::*;
use super::{
    ROOT, after, answered, child_of, command, launched, launches, says, script, session_update,
    started, status, steering,
};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::SteerDelivery;

fn work(child: &str, title: &str, name: &str) -> Value {
    let update = json!({"sessionUpdate": "tool_call", "toolCallId": format!("{child}:{name}"),
                        "title": name, "status": "completed"});
    child_of(
        ROOT,
        child,
        title,
        json!({"type": "update", "update": update}),
    )
}

fn turns(child: &str, title: &str, status: &str) -> Value {
    child_of(
        ROOT,
        child,
        title,
        json!({"type": "status", "status": status}),
    )
}

#[tokio::test]
async fn two_sub_agents_of_one_name_each_show_under_their_own_launch() {
    let report = steering(&[])
        .play(json!([
            launches("call-1", "twin"),
            launched("call-1", "a"),
            turns("a", "twin", "running"),
            launches("call-2", "twin"),
            turns("b", "twin", "running"),
            work("b", "twin", "work of b"),
            work("a", "twin", "work of a"),
            turns("b", "twin", "completed"),
            turns("a", "twin", "completed"),
            answered(),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool twin (completed)",
            "  tool work of a (completed)",
            "tool twin (completed)",
            "  tool work of b (completed)",
        ]
    );
}

#[tokio::test]
async fn work_waits_for_its_launch_to_return_when_two_could_have_started_it() {
    let report = steering(&[])
        .play(json!([
            launches("call-1", "twin"),
            launches("call-2", "twin"),
            turns("b", "twin", "running"),
            work("b", "twin", "work of b"),
            turns("a", "twin", "running"),
            work("a", "twin", "work of a"),
            launched("call-1", "a"),
            launched("call-2", "b"),
            turns("a", "twin", "completed"),
            turns("b", "twin", "completed"),
            answered(),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool twin (completed)",
            "  tool work of a (completed)",
            "tool twin (completed)",
            "  tool work of b (completed)",
        ]
    );
}

fn build(status: &str) -> Value {
    session_update(json!({"sessionUpdate": "tool_call", "toolCallId": "build",
                          "title": "build", "status": status}))
}

#[tokio::test]
async fn work_no_launch_can_claim_shows_before_what_follows_it() {
    let report = steering(&[])
        .play(json!([
            build("in_progress"),
            turns("alpha", "alpha", "running"),
            work("alpha", "alpha", "work of alpha"),
            launches("call-late", "late"),
            launched("call-late", "late"),
            build("completed"),
            turns("alpha", "alpha", "completed"),
            answered(),
        ]))
        .await;
    assert_eq!(
        report.outline(),
        [
            "tool build (completed)",
            "tool alpha (completed)",
            "  tool work of alpha (completed)",
            "tool subagent (completed)",
        ]
    );
}

#[tokio::test]
async fn work_shows_at_once_while_another_launch_has_not_returned() {
    let play = script([
        started("alpha").into(),
        vec![
            launches("call-beta", "beta"),
            command("alpha", "in_progress"),
            after(2),
            status("alpha", "completed"),
            launched("call-beta", "beta"),
            answered(),
        ],
    ]);
    let (report, told) = during(&steering(&[]), play, "shell", |aim| async move {
        aim.tell("alpha", "use blue").await.unwrap()
    })
    .await;
    assert_eq!(told, SteerDelivery::Accepted);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
}

#[tokio::test]
async fn a_sub_agent_launched_again_works_on_under_its_first_launch() {
    let play = script([
        started("alpha").into(),
        vec![
            status("alpha", "completed"),
            launches("call-more", "alpha"),
            launched("call-more", "alpha"),
            status("alpha", "running"),
            work("alpha", "alpha", "more work"),
            status("alpha", "completed"),
            answered(),
        ],
    ]);
    let outline = steering(&[]).play(play).await.outline();
    let first = outline.iter().position(|line| line.contains("alpha"));
    let work = outline.iter().position(|line| line.contains("more work"));
    assert_eq!((first, work), (Some(0), Some(1)), "{outline:#?}");
}

#[tokio::test]
async fn why_a_sub_agent_failed_shows_under_it() {
    for (error, shown) in [
        (json!({"message": "out of credit"}), "out of credit"),
        (Value::Null, "OpenCode gave no reason."),
    ] {
        let play = script([
            started("alpha").into(),
            vec![
                child_of(
                    ROOT,
                    "alpha",
                    "alpha",
                    json!({"type": "status", "status": "failed", "error": error}),
                ),
                says("m1", "It failed."),
                answered(),
            ],
        ]);
        let report = steering(&[]).play(play).await;
        let outline = report.outline();
        assert_eq!(outline[0], "tool alpha (failed)", "{outline:#?}");
        assert!(
            outline[1].starts_with("  ") && report.items.iter().any(|item| item.text == shown),
            "{outline:#?}"
        );
        assert_eq!(report.outcome, Some(TerminalRunStatus::Completed));
    }
}
