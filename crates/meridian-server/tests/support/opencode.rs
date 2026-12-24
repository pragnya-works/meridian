//! OpenCode in a runtime, told to use a scripted model, and what the tests of
//! its sub-agents ask of it.

use super::app::{App, item};
use super::model::Model;

use meridian_core::domain::{
    MessageRole, RunStatus, RuntimeMode, ThreadState, TurnItem, TurnItemStatus,
};
use meridian_core::ids::TurnItemId;
use meridian_provider::ProviderDriver;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

pub struct Stage {
    pub model: Model,
    pub app: App,
    _home: tempfile::TempDir,
}

/// OpenCode, told to use the scripted model and nothing of the user's.
fn opencode(model: &Model, home: &Path) -> Arc<dyn ProviderDriver> {
    let profile = json!({
        "model": "scripted/model",
        "enabled_providers": ["scripted"],
        "permissions": [{"action": "shell", "resource": "*", "effect": "ask"}],
        "providers": {"scripted": {
            "package": "@opencode/ai/providers/openai-compatible",
            "name": "Scripted",
            "env": ["SCRIPTED_KEY"],
            "settings": {"baseURL": format!("http://{}", model.address), "encoding": "none"},
            "models": {"model": {
                "name": "Scripted", "modelID": "model", "tool_call": true,
                "limit": {"context": 100_000, "output": 4_000}
            }}
        }}
    });
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut env = vec![
        ("PATH".to_owned(), std::env::var("PATH").unwrap()),
        ("HOME".to_owned(), text(home)),
        ("SCRIPTED_KEY".to_owned(), "local".to_owned()),
        ("OPENCODE_CONFIG_CONTENT".to_owned(), profile.to_string()),
        ("OPENCODE_DISABLE_MODELS_FETCH".to_owned(), "1".to_owned()),
        ("OPENCODE_DISABLE_PROJECT_CONFIG".to_owned(), "1".to_owned()),
        ("NO_PROXY".to_owned(), "127.0.0.1".to_owned()),
        ("no_proxy".to_owned(), "127.0.0.1".to_owned()),
    ];
    for kind in ["CONFIG", "DATA", "CACHE", "STATE"] {
        let path = home.join(kind.to_lowercase());
        std::fs::create_dir_all(&path).unwrap();
        env.push((format!("XDG_{kind}_HOME"), text(&path)));
    }
    Arc::new(AcpProvider::new(AcpProviderConfig {
        instance_id: "opencode".into(),
        display_name: "OpenCode".into(),
        program: "opencode".into(),
        args: vec!["acp".into()],
        env,
        mcp_servers: json!([]),
    }))
}

pub async fn stage(mode: RuntimeMode) -> Stage {
    let model = Model::start().await;
    let home = tempfile::tempdir().unwrap();
    let app = App::in_mode(opencode(&model, home.path()), mode).await;
    Stage {
        model,
        app,
        _home: home,
    }
}

/// The row of the sub-agent called `name`, in the latest turn that has one.
pub fn row<'a>(state: &'a ThreadState, name: &str) -> Option<&'a TurnItem> {
    state.turn_items.iter().rev().find(|item| {
        let launches = item
            .payload
            .as_ref()
            .is_some_and(|payload| payload["launchesAgent"] == true);
        launches && item.title.as_deref() == Some(name)
    })
}

/// What the sub-agent behind `launch` said.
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
    /// The rows of `names`, once each is shown working.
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

    /// The thread still takes a turn.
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

    /// The requests that wait for the user, once there are `count`.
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
