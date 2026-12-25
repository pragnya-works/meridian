use super::*;
use crate::delegation::events::{Outcome, Report};
use meridian_core::domain::{ProviderRequestKind, TurnItemKind, TurnItemStatus};
use meridian_core::ids::RuntimeRequestId;
use meridian_core::user_input::InputStatus;

fn said(message_id: &MessageId, text: &str) -> ProviderEvent {
    ProviderEvent::AssistantDelta {
        thread_id: ThreadId::new(),
        run_id: RunId::new(),
        message_id: message_id.clone(),
        text: text.to_owned(),
        stream_timing: None,
    }
}

fn asked(request_id: &RuntimeRequestId, kind: ProviderRequestKind) -> ProviderEvent {
    ProviderEvent::PermissionRequested {
        thread_id: ThreadId::new(),
        run_id: RunId::new(),
        request_id: request_id.clone(),
        parent_item_id: None,
        kind,
        prompt: "Which one?".to_owned(),
        payload: None,
    }
}

fn row_of(event: Option<ProviderEvent>) -> (TurnItemId, bool) {
    match event.unwrap() {
        ProviderEvent::TurnItemUpdate {
            item_id,
            append_text,
            ..
        } => (item_id, append_text),
        event => panic!("{event:?}"),
    }
}

#[test]
fn each_reply_keeps_its_row_and_the_last_with_text_is_the_answer() {
    let turn = idle_turn();
    let mut report = Report::new(TurnItemId::new());
    assert_eq!(report.answer(), "");
    let [first, second, blank] = [(); 3].map(|()| MessageId::new());
    let mut say = |id: &MessageId, text: &str| row_of(report.translate(&turn, said(id, text)));
    let (first_row, appended) = say(&first, "one ");
    assert!(appended);
    let (second_row, _) = say(&second, "two");
    assert_eq!(say(&first, "more").0, first_row);
    assert_ne!(first_row, second_row);
    say(&blank, " \n");
    assert_eq!(report.answer(), "two");
}

#[test]
fn what_a_sub_agent_left_open_is_closed_with_it() {
    let turn = idle_turn();
    let launch = TurnItemId::new();
    let mut report = Report::new(launch.clone());
    let [question, approval, answered] = [(); 3].map(|()| RuntimeRequestId::new());
    report.translate(&turn, asked(&question, ProviderRequestKind::UserInput));
    report.translate(&turn, asked(&approval, ProviderRequestKind::Command));
    report.translate(&turn, asked(&answered, ProviderRequestKind::Command));
    let withdrawn = ProviderEvent::PermissionWithdrawn {
        thread_id: ThreadId::new(),
        request_id: answered,
    };
    report.translate(&turn, withdrawn);
    let events = report.settle(&turn, &Outcome::failed("out of credit"));
    assert_eq!(events.len(), 3, "{events:#?}");
    let thread_id = turn.thread_id.clone();
    assert!(events.contains(&ProviderEvent::UserInputClosed {
        thread_id: thread_id.clone(),
        request_id: question,
        status: InputStatus::Closed,
    }));
    assert!(events.contains(&ProviderEvent::PermissionWithdrawn {
        thread_id,
        request_id: approval,
    }));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderEvent::TurnItemUpdate { parent_item_id, kind, status, text, .. }
            if parent_item_id.as_ref() == Some(&launch)
                && *kind == TurnItemKind::Error
                && *status == TurnItemStatus::Failed
                && text.as_deref() == Some("out of credit")
    )));
}
