use super::{Catalog, Discovery, LiveConfig, Setting};
use meridian_acp::Sequenced;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

fn model_option(current: &str) -> Value {
    json!({"id":"model","category":"model","type":"select","currentValue":current,
               "options":[{"value":"auto","name":"auto"},{"value":"opus","name":"Opus"}]})
}

fn effort_option(current: &str) -> Value {
    json!({"id":"effortLevel","category":"thought_level","type":"select","currentValue":current,
               "options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]})
}

fn config_update(options: Value) -> Value {
    json!({"sessionUpdate":"config_option_update","configOptions":options})
}

fn late_reports(discovery: &mut Discovery) {
    let mode = json!({"id":"mode","category":"mode","type":"select","currentValue":"vibe",
                          "options":[{"value":"vibe","name":"Default"},{"value":"plan","name":"Plan"}]});
    discovery.apply_session(
            &json!({"sessionId":"s","modes":{"currentModeId":"vibe","availableModes":[{"id":"vibe","name":"Default"},{"id":"plan","name":"Plan"}]},
                    "configOptions":[mode.clone()]}),
            10,
        );
    discovery.apply_update(
        &config_update(json!([mode.clone(), model_option("auto")])),
        11,
    );
    discovery.apply_update(
        &config_update(json!([mode, model_option("opus"), effort_option("high")])),
        12,
    );
}

#[test]
fn models_reported_after_the_session_reply_are_kept() {
    let mut discovery = Discovery::default();
    late_reports(&mut discovery);
    assert_eq!(
        discovery
            .models()
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["auto", "opus"]
    );
    assert_eq!(discovery.current_model().as_deref(), Some("opus"));
    assert_eq!(
        discovery.reasoning().unwrap().current.as_deref(),
        Some("high")
    );
    assert_eq!(discovery.plan_mode().as_deref(), Some("plan"));
}

#[test]
fn an_older_report_handled_late_does_not_replace_a_newer_one() {
    let mut discovery = Discovery::default();
    discovery.apply_update(&config_update(json!([model_option("opus")])), 12);
    assert!(!discovery.apply_session(&json!({"configOptions":[model_option("auto")]}), 10));
    assert_eq!(discovery.current_model().as_deref(), Some("opus"));
    assert!(discovery.apply_session(
        &json!({"modes":{"currentModeId":"code","availableModes":[{"id":"code"}]}}),
        10
    ));
    assert_eq!(discovery.modes(), ["code"]);
}

fn reply(value: Value, sent_after: u64, seq: u64) -> Sequenced {
    Sequenced {
        value,
        seq,
        sent_after,
    }
}

#[test]
fn a_model_switch_without_a_complete_list_drops_the_old_levels() {
    let mut discovery = Discovery::default();
    discovery.apply_update(
        &config_update(json!([model_option("auto"), effort_option("low")])),
        1,
    );
    discovery.apply_reply(
        Setting::Config("model"),
        &json!("opus"),
        &reply(json!({}), 1, 2),
    );
    assert_eq!(discovery.current_model().as_deref(), Some("opus"));
    assert!(discovery.reasoning().is_none());
    discovery.apply_update(
        &config_update(json!([model_option("opus"), effort_option("high")])),
        3,
    );
    assert_eq!(
        discovery.reasoning().unwrap().current.as_deref(),
        Some("high")
    );
}

fn legacy_session() -> Discovery {
    let mut discovery = Discovery::default();
    discovery.apply_session(
        &json!({"models":{"currentModelId":"a","availableModels":[{"modelId":"a"},{"modelId":"b"}]},
                    "configOptions":[effort_option("low")]}),
        1,
    );
    discovery
}

#[test]
fn levels_reported_while_the_agent_switches_models_are_kept() {
    let mut discovery = legacy_session();
    discovery.apply_update(&config_update(json!([effort_option("high")])), 3);
    discovery.apply_reply(Setting::LegacyModel, &json!("b"), &reply(json!({}), 2, 4));
    assert_eq!(discovery.current_model().as_deref(), Some("b"));
    assert_eq!(
        discovery.reasoning().unwrap().current.as_deref(),
        Some("high")
    );

    let mut discovery = legacy_session();
    discovery.apply_reply(Setting::LegacyModel, &json!("b"), &reply(json!({}), 2, 4));
    assert!(discovery.reasoning().is_none());
    assert!(discovery.apply_update(&config_update(json!([effort_option("high")])), 3));
    assert_eq!(
        discovery.reasoning().unwrap().current.as_deref(),
        Some("high")
    );

    let mut discovery = legacy_session();
    discovery.apply_reply(Setting::LegacyModel, &json!("b"), &reply(json!({}), 2, 4));
    assert!(!discovery.apply_update(&config_update(json!([effort_option("low")])), 2));
    assert!(discovery.reasoning().is_none());
}

#[test]
fn config_options_take_precedence_over_the_older_fields() {
    let mut discovery = Discovery::default();
    discovery.apply_session(
            &json!({"models":{"currentModelId":"legacy","availableModels":[{"modelId":"legacy"}]},
                    "modes":{"currentModeId":"default","availableModes":[{"id":"default"}]},
                    "configOptions":[model_option("auto"),
                        {"id":"agent","category":"mode","type":"select","currentValue":"build",
                         "options":[{"value":"build","name":"Build"},{"value":"plan","name":"Plan"}]}]}),
            1,
        );
    assert_eq!(discovery.current_model().as_deref(), Some("auto"));
    assert!(matches!(
        discovery.model_setting(),
        Setting::Config("model")
    ));
    assert!(matches!(discovery.mode_setting(), Setting::Config("agent")));
    assert_eq!(discovery.current_mode().as_deref(), Some("build"));
}

#[test]
fn uncategorized_and_grouped_options_are_understood() {
    let mut discovery = Discovery::default();
    discovery.apply_update(
            &config_update(json!([{"id":"model","type":"select","currentValue":"x",
                "options":[{"group":"g","name":"G","options":[{"value":"x","name":"X"},{"value":"y","name":"Y"}]}]}])),
            1,
        );
    assert!(discovery.offers_model("y"));
    assert_eq!(discovery.current_model().as_deref(), Some("x"));
}

#[test]
fn the_catalog_learns_defaults_only_from_untouched_sessions() {
    let mut catalog = Catalog::default();
    let mut discovery = Discovery::default();
    discovery.apply_session(&json!({"configOptions":[]}), 1);
    assert!(!catalog.learn(&discovery), "nothing reported yet");
    discovery.apply_update(&config_update(json!([model_option("auto")])), 2);
    assert!(catalog.learn(&discovery), "the list is learned at once");
    assert_eq!(
        catalog.default_model, None,
        "a session still reporting has no defaults yet"
    );
    late_reports(&mut discovery);
    discovery.settled = true;
    assert!(catalog.learn(&discovery));
    assert_eq!(catalog.default_model.as_deref(), Some("opus"));

    let mut chosen = discovery.clone();
    chosen.chosen = true;
    chosen.apply_reply(
        Setting::Config("model"),
        &json!("auto"),
        &reply(json!({}), 12, 20),
    );
    assert!(!catalog.learn(&chosen));
    assert_eq!(catalog.default_model.as_deref(), Some("opus"));

    let options = catalog.options();
    assert!(options[1].is_default);
    assert_eq!(options[1].reasoning_efforts.len(), 2);
    assert!(options[0].reasoning_discovery_pending);
}

#[tokio::test]
async fn waiters_see_settings_that_arrive_after_they_start() {
    let live = std::sync::Arc::new(LiveConfig::new(|_| {}));
    let deadline = Instant::now() + Duration::from_secs(60);
    let waiter = tokio::spawn({
        let live = live.clone();
        async move { live.wait_until("s", deadline, Discovery::has_models).await }
    });
    tokio::task::yield_now().await;
    live.update("s", |discovery| {
        discovery.apply_update(&config_update(json!([model_option("auto")])), 1)
    });
    assert!(waiter.await.unwrap());
}

#[tokio::test]
async fn waiting_ends_when_the_agent_exits() {
    let live = std::sync::Arc::new(LiveConfig::new(|_| {}));
    let waiter = tokio::spawn({
        let live = live.clone();
        async move {
            live.wait_until(
                "s",
                Instant::now() + Duration::from_secs(60),
                Discovery::has_models,
            )
            .await
        }
    });
    tokio::task::yield_now().await;
    live.close();
    assert!(
        !tokio::time::timeout(Duration::from_secs(60), waiter)
            .await
            .unwrap()
            .unwrap()
    );
}

#[test]
fn a_models_description_is_carried_through() {
    let models = super::options(
        Some(&serde_json::json!([
            {"modelId": "a", "name": "A", "description": "Quick"},
            {"modelId": "b"},
        ])),
        "modelId",
        "name",
    );
    assert_eq!(models[0].description, "Quick");
    assert_eq!(models[1].description, "");
}
