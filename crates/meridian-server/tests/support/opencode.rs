use super::app::{App, item};
use super::model::Model;
use super::opencode_driver::driver;

use meridian_core::domain::{
    MessageRole, RunStatus, RuntimeMode, ThreadState, TurnItem, TurnItemStatus,
};
use meridian_core::ids::TurnItemId;
use serde_json::json;

pub struct Stage {
    pub model: Model,
    pub app: App,
    _home: tempfile::TempDir,
}

pub async fn stage(mode: RuntimeMode) -> Stage {
    let model = Model::start().await;
    let home = tempfile::tempdir().unwrap();
    let app = App::in_mode(
        driver(
            format!("http://{}", model.address),
            Some(json!([{"action": "shell", "resource": "*", "effect": "ask"}])),
            home.path(),
        ),
        mode,
    )
    .await;
    Stage {
        model,
        app,
        _home: home,
    }
}

pub fn row<'a>(state: &'a ThreadState, name: &str) -> Option<&'a TurnItem> {
    state.turn_items.iter().rev().find(|item| {
        let launches = item
            .payload
            .as_ref()
            .is_some_and(|payload| payload["launchesAgent"] == true);
        launches && item.title.as_deref() == Some(name)
    })
}

pub fn said(state: &ThreadState, launch: &TurnItemId) -> String {
    state
        .turn_items
        .iter()
        .filter(|item| item.parent_item_id.as_ref() == Some(launch))
        .filter_map(|item| item.text.as_deref())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn replies(state: &ThreadState) -> Vec<&str> {
    state
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Assistant)
        .map(|message| message.text.as_str())
        .collect()
}

pub fn last_run(state: &ThreadState) -> RunStatus {
    state.runs.last().unwrap().status
}

impl Stage {
    pub async fn working(&self, names: &[&str]) -> Vec<TurnItemId> {
        let shown = |state: &ThreadState| {
            names.iter().all(|name| {
                row(state, name).is_some_and(|row| {
                    row.status == TurnItemStatus::Streaming && row.stoppable() && row.messageable()
                })
            })
        };
        let state = self.app.wait(shown).await;
        for name in names {
            self.model.asked(name, |_| true).await;
        }
        names
            .iter()
            .map(|name| row(&state, name).unwrap().id.clone())
            .collect()
    }

    pub async fn ends_as(&self, launch: &TurnItemId, status: TurnItemStatus) -> ThreadState {
        self.app
            .wait(|state| item(state, launch).status == status)
            .await
    }

    pub async fn completes(&self) -> ThreadState {
        let state = self.app.finished().await;
        assert_eq!(last_run(&state), RunStatus::Completed, "{:#?}", state.runs);
        state
    }

    pub async fn takes_another_turn(&self) {
        self.say("Are you there?").await;
        let state = self
            .app
            .wait(|state| replies(state).last() == Some(&"OK."))
            .await;
        assert!(!state.turn_items.is_empty());
        self.completes().await;
    }

    pub async fn say(&self, text: &str) {
        self.app
            .runtime
            .dispatch_message(meridian_server::DispatchMessageInput {
                thread_id: self.app.thread_id.clone(),
                message_id: meridian_core::ids::MessageId::new(),
                text: text.to_owned(),
            })
            .await
            .unwrap();
    }

    pub async fn asks(&self, count: usize) -> ThreadState {
        let open = |state: &ThreadState| {
            let requests = state.runtime_requests.iter();
            requests
                .filter(|request| request.resolved_at.is_none())
                .count()
                == count
        };
        self.app.wait(open).await
    }
}
