#[path = "control/messages.rs"]
mod messages;
#[path = "control/stops.rs"]
mod stops;

use super::*;
use meridian_core::ids::TurnItemId;
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{SteerDelivery, SubAgentMessage};
use std::collections::HashMap;
use std::future::Future;
use tokio::sync::{oneshot, watch};

type Delivered = Result<SteerDelivery, ProviderError>;

pub(super) struct Aim {
    pub(super) provider: Arc<dyn ProviderDriver>,
    pub(super) thread_id: ThreadId,
    pub(super) run_id: RunId,
    pub(super) launches: HashMap<String, TurnItemId>,
    pub(super) titles: watch::Receiver<Vec<String>>,
}

impl Aim {
    pub(super) async fn saw(&self, title: &str) {
        let mut titles = self.titles.clone();
        titles
            .wait_for(|titles| titles.iter().any(|seen| seen == title))
            .await
            .unwrap();
    }

    pub(super) async fn stop(&self, title: &str) -> Delivered {
        self.provider
            .stop_sub_agent(&self.thread_id, &self.run_id, &self.launches[title])
            .await
    }

    pub(super) async fn tell(&self, title: &str, text: &str) -> Delivered {
        let id = TurnItemId::new();
        let message = SubAgentMessage { id: &id, text };
        self.provider
            .message_sub_agent(
                &self.thread_id,
                &self.run_id,
                &self.launches[title],
                message,
            )
            .await
    }
}

pub(super) async fn during<T, F>(
    session: &Session,
    script: Value,
    cue: &str,
    act: impl FnOnce(Aim) -> F,
) -> (Report, T)
where
    T: Send + std::fmt::Debug + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let (done, outcome) = oneshot::channel();
    let mut act = Some((act, done));
    let mut launches = HashMap::new();
    let titles = watch::Sender::new(Vec::new());
    let report = session
        .play_with(script, |event, run_id| {
            let ProviderEvent::TurnItemUpdate {
                item_id,
                title: Some(title),
                ..
            } = event
            else {
                return;
            };
            launches.insert(title.clone(), item_id.clone());
            titles.send_modify(|titles| titles.push(title.clone()));
            if title == cue
                && let Some((act, done)) = act.take()
            {
                let acting = act(Aim {
                    provider: session.provider.clone(),
                    thread_id: session.thread_id.clone(),
                    run_id: run_id.clone(),
                    launches: launches.clone(),
                    titles: titles.subscribe(),
                });
                tokio::spawn(async move { done.send(acting.await).unwrap() });
            }
        })
        .await;
    (report, outcome.await.expect("the cue never came"))
}

fn heard(report: &Report) -> Vec<Value> {
    serde_json::from_str(report.said()[0]).unwrap()
}

fn assert_told_of_stop(heard: &Value, to: Option<&str>, name: &str) {
    match to {
        Some(to) => assert_eq!(heard["steer"], to),
        None => assert!(heard["turn"].as_str().unwrap().starts_with("turn-")),
    }
    let text = heard["text"].as_str().unwrap();
    let start = format!("The user stopped the sub-agent {name} in the app.");
    assert!(text.starts_with(&start), "{text}");
}

fn received() -> Value {
    cx::said("$ROOT", "$TURN", "m", "$RECEIVED")
}

fn finished() -> Value {
    cx::ended("$ROOT", "$TURN", "completed")
}

#[tokio::test]
async fn a_turn_being_stopped_takes_no_more_requests() {
    let script = json!([
        cx::spawned("$ROOT", "$TURN", "child", "helper"),
        cx::started("child", "c1"),
        cx::command("child", "c1", "make", "inProgress"),
        {"await": 2},
        cx::ended("child", "c1", "interrupted"),
        cx::ended("$ROOT", "$TURN", "interrupted"),
    ]);
    let (report, outcomes) = during(
        &Session::new(codex()),
        script,
        "run make",
        |aim| async move {
            let (thread_id, run_id) = (aim.thread_id.clone(), aim.run_id.clone());
            aim.provider
                .interrupt_turn(thread_id, run_id)
                .await
                .unwrap();
            let title = "Delegate to helper";
            [
                aim.stop(title).await.unwrap(),
                aim.tell(title, "hi").await.unwrap(),
            ]
        },
    )
    .await;
    assert_eq!(outcomes, [SteerDelivery::Unavailable; 2]);
    assert_eq!(report.outcome, Some(TerminalRunStatus::Interrupted));
}

#[tokio::test]
async fn an_agent_that_cannot_do_it_says_so_up_front() {
    let can = claude().descriptor().capabilities;
    assert!(!can.stop_sub_agents && !can.message_sub_agents);
    let can = codex().descriptor().capabilities;
    assert!(can.stop_sub_agents && can.message_sub_agents);
    let aim = Aim {
        provider: claude(),
        thread_id: ThreadId::new(),
        run_id: RunId::new(),
        launches: HashMap::from([("x".to_owned(), TurnItemId::new())]),
        titles: watch::channel(Vec::new()).1,
    };
    assert_eq!(aim.stop("x").await.unwrap(), SteerDelivery::Unavailable);
    assert_eq!(
        aim.tell("x", "hi").await.unwrap(),
        SteerDelivery::Unavailable
    );
}
