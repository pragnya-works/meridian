use super::*;
use crate::delegation::events::Outcome;
use crate::delegation::turn::{NewTask, Next, Post};
use futures_util::FutureExt;

struct Work {
    turn: Turn,
    stop: watch::Receiver<bool>,
}

impl Work {
    fn new() -> Self {
        let turn = idle_turn();
        let stop = turn.stop.subscribe();
        Self { turn, stop }
    }

    fn add(&self, parent: Option<&TurnItemId>) -> Result<TurnItemId, String> {
        let new = NewTask {
            parent: parent.cloned(),
            title: "Look".to_owned(),
            brief: "look".to_owned(),
            agent: "played".to_owned(),
            driver: self.turn.driver.clone(),
        };
        self.turn.add(new).map(|(launch, _)| launch)
    }

    fn end(&self, launch: &TurnItemId, answer: &str) {
        let outcome = Outcome {
            status: TerminalRunStatus::Completed,
            error: None,
            answer: answer.to_owned(),
        };
        self.turn.end(launch, outcome);
    }

    fn next(&mut self, node: Option<&TurnItemId>) -> Option<Next> {
        self.turn.next(node, &mut self.stop).now_or_never()
    }

    fn prompt(&mut self, node: Option<&TurnItemId>) -> String {
        match self.next(node) {
            Some(Next::Prompt { text, .. }) => text,
            _ => panic!("no prompt is ready"),
        }
    }

    fn waits(&mut self, node: Option<&TurnItemId>) -> bool {
        self.next(node).is_none()
    }

    fn is_done(&mut self, node: Option<&TurnItemId>) -> bool {
        matches!(self.next(node), Some(Next::Done))
    }

    fn settled(&self, node: Option<&TurnItemId>) -> bool {
        self.turn.settled(node).now_or_never().is_some()
    }

    fn takes(&self, node: Option<&TurnItemId>) -> bool {
        self.turn.post(node, post("hello")).is_ok()
    }

    fn takes_ahead(&self, launch: &TurnItemId) -> bool {
        self.turn.post_ahead(launch, post("hello")).is_ok()
    }

    fn is_stopped(&self, launch: &TurnItemId) -> bool {
        self.turn.read(launch, |task| *task.stop.borrow()).unwrap()
    }
}

fn post(text: &str) -> Post {
    Post {
        text: text.to_owned(),
        attachments: vec![],
        taken: oneshot::channel().0,
    }
}

#[test]
fn a_sub_agent_that_ended_or_is_being_stopped_starts_no_other() {
    let work = Work::new();
    let [working, stopped, ended] = [(); 3].map(|()| work.add(None).unwrap());
    work.turn.stop_task(&stopped);
    work.end(&ended, "");
    for gone in [&stopped, &ended] {
        assert_eq!(
            work.add(Some(gone)).unwrap_err(),
            "The sub-agent that asked is being stopped."
        );
    }
    let below = work.add(Some(&working)).unwrap();
    assert_eq!(
        work.add(Some(&below)).unwrap_err(),
        "A sub-agent this deep cannot start another."
    );
    work.turn.stop.send_replace(true);
    assert_eq!(work.add(None).unwrap_err(), "The turn is being stopped.");
}

#[test]
fn a_message_is_taken_only_by_who_will_read_it() {
    let mut work = Work::new();
    assert!(!work.takes(None), "the agent is still replying");
    let [working, stopped, ended, done] = [(); 4].map(|()| work.add(None).unwrap());
    assert!(work.waits(None));
    assert!(work.takes(None));
    work.turn.stop_task(&stopped);
    work.end(&ended, "");
    assert!(work.is_done(Some(&done)));
    for (launch, takes) in [
        (&working, true),
        (&stopped, false),
        (&ended, false),
        (&done, false),
    ] {
        assert_eq!(work.takes(Some(launch)), takes);
    }
    assert!(!work.takes(Some(&TurnItemId::new())));
}

#[test]
fn a_message_goes_ahead_only_of_a_task_not_yet_begun() {
    let work = Work::new();
    let [queued, begun, stopped, ended] = [(); 4].map(|()| work.add(None).unwrap());
    assert!(work.turn.begin(&begun).is_empty());
    work.turn.stop_task(&stopped);
    work.end(&ended, "");
    for (launch, takes) in [
        (&queued, true),
        (&begun, false),
        (&stopped, false),
        (&ended, false),
    ] {
        assert_eq!(work.takes_ahead(launch), takes);
    }
    let texts = |posts: Vec<Post>| posts.into_iter().map(|post| post.text).collect::<Vec<_>>();
    assert_eq!(texts(work.turn.begin(&queued)), ["hello"]);
    assert!(work.turn.begin(&queued).is_empty());
}

#[test]
fn results_wait_for_the_last_sub_agent_unless_a_message_comes_first() {
    let mut work = Work::new();
    let [first, second, third] = [(); 3].map(|()| work.add(None).unwrap());
    let other = work.add(Some(&third)).unwrap();
    work.end(&first, "one");
    assert!(work.waits(None));
    assert!(work.takes(None));
    let prompt = work.prompt(None);
    let (message, results) = prompt.split_once("\n\n").unwrap();
    assert_eq!(message, "hello");
    assert!(results.contains("one") && results.contains("id=\"t1\""));
    assert!(!results.contains("t2") && !results.contains("t3"));

    work.end(&second, "two");
    assert!(work.waits(None));
    work.end(&other, "below");
    assert!(work.waits(None));
    work.end(&third, "three");
    let prompt = work.prompt(None);
    assert!(prompt.starts_with("These sub-agents of yours have finished."));
    assert!(prompt.contains("two") && prompt.contains("three"));
    assert!(!prompt.contains("one") && !prompt.contains("below"));
    assert!(work.is_done(None));
    assert!(!work.takes(None));
}

#[test]
fn a_message_alone_comes_without_results() {
    let mut work = Work::new();
    work.add(None).unwrap();
    assert!(work.waits(None));
    assert!(work.takes(None));
    assert_eq!(work.prompt(None), "hello");
    assert!(!work.takes(None), "the agent replies to the message");
}

#[test]
fn a_result_read_already_is_not_waited_for_or_sent() {
    let mut work = Work::new();
    let task = work.add(None).unwrap();
    let working = work.turn.status(&task);
    assert_eq!(working.as_deref(), Some("t1 is still working: Look"));
    work.end(&task, "one");
    assert!(work.turn.status(&task).unwrap().contains("one"));
    assert!(work.is_done(None));
}

#[test]
fn an_agent_ends_after_all_it_started_and_no_others() {
    let work = Work::new();
    assert!(work.settled(None));
    let [parent, sibling] = [(); 2].map(|()| work.add(None).unwrap());
    assert!(work.settled(Some(&parent)));
    let child = work.add(Some(&parent)).unwrap();
    assert!(!work.settled(Some(&parent)));
    assert!(work.settled(Some(&sibling)));
    work.end(&child, "");
    assert!(work.settled(Some(&parent)));
    assert!(!work.settled(None));
    work.end(&parent, "");
    assert!(!work.settled(None));
    work.end(&sibling, "");
    assert!(work.settled(None));
}

#[test]
fn a_stop_reaches_a_sub_agent_and_those_below_it_once() {
    let work = Work::new();
    let [parent, sibling] = [(); 2].map(|()| work.add(None).unwrap());
    let child = work.add(Some(&parent)).unwrap();
    assert!(work.turn.stop_task(&child));
    assert!(work.is_stopped(&child) && !work.is_stopped(&parent));
    assert!(work.turn.stop_task(&parent));
    assert!(work.is_stopped(&parent) && !work.is_stopped(&sibling));
    work.end(&parent, "");
    assert!(!work.turn.stop_task(&parent));
    assert!(!work.turn.stop_task(&TurnItemId::new()));
    work.turn.stop_all();
    assert!(work.is_stopped(&sibling));
}

#[test]
fn a_result_is_cut_one_byte_past_what_an_agent_can_take() {
    let work = Work::new();
    for (length, kept, cut) in [
        (16 * 1024 - 1, 16 * 1024 - 1, false),
        (16 * 1024, 16 * 1024, false),
        (16 * 1024 + 1, 16 * 1024, true),
    ] {
        let task = work.add(None).unwrap();
        work.end(&task, &"#".repeat(length));
        let result = work.turn.status(&task).unwrap();
        assert_eq!(result.matches('#').count(), kept);
        assert_eq!(result.contains("too long to include"), cut, "{length}");
    }
}
