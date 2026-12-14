//! The composer's menu: the models with what each is for, the rest behind
//! "More models", and the agents to the side.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::Thread;
use meridian_provider::ModelOption;
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

mod support;
use support::{provider, shell_with_thread};

fn harness(shell: Shell) -> Harness<'static, Shell> {
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, shell| shell.ui(ui), shell);
    steps(&mut harness, 6);
    harness
}

fn steps(harness: &mut Harness<'_, Shell>, count: usize) {
    for _ in 0..count {
        harness.step();
    }
}

fn open(harness: &mut Harness<'_, Shell>, label: &str) {
    harness.get_by_role_and_label(Role::Button, label).click();
    steps(harness, 8);
}

/// A thread on the replay agent with `names` to choose from, the first of them
/// the agent's default.
fn shell_with_models(pinned: Option<&str>, names: &[&str]) -> (Shell, Thread) {
    let (mut shell, _, mut thread) = shell_with_thread("Menu");
    thread.model_selection.model = pinned.map(str::to_owned);
    shell.model.threads[0] = thread.clone();
    if let Some(state) = shell.model.thread.as_mut() {
        state.thread = Some(thread.clone());
    }
    shell.apply(ClientUpdate::Models {
        model: None,
        provider_instance_id: thread.model_selection.provider_instance_id.clone(),
        result: Ok(names
            .iter()
            .enumerate()
            .map(|(index, name)| ModelOption {
                id: name.to_lowercase(),
                name: (*name).to_owned(),
                description: format!("What {name} is for"),
                is_default: index == 0,
                ..Default::default()
            })
            .collect()),
    });
    (shell, thread)
}

fn selections(harness: &mut Harness<'_, Shell>) -> Vec<(String, Option<String>)> {
    harness
        .state_mut()
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::UpdateThread(input) => input
                .model_selection
                .map(|selection| (selection.provider_instance_id, selection.model)),
            _ => None,
        })
        .collect()
}

fn painted(harness: &Harness<'_, Shell>, wanted: &str) -> bool {
    harness.output().shapes.iter().any(|clipped| {
        matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.job.text == wanted)
    })
}

#[test]
fn model_errors_wrap_at_natural_spacing_and_remain_accessible() {
    for message in [
        "Offline".to_owned(),
        format!(
            "Can’t find the project folder “/workspace/{}”. Restore it.",
            "a".repeat(90)
        ),
        format!(
            "Agent unavailable.\nCheck the configuration for {}.",
            "Café বাংলা ".repeat(12)
        ),
    ] {
        let (shell, _, thread) = shell_with_thread("Menu");
        let mut harness = harness(shell);
        harness.state_mut().apply(ClientUpdate::Models {
            model: None,
            provider_instance_id: thread.model_selection.provider_instance_id,
            result: Err(message.clone()),
        });
        steps(&mut harness, 2);
        open(&mut harness, "Replay (offline)");
        harness.get_by_label(&message);
        let galley = harness
            .output()
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                egui::Shape::Text(text) if text.galley.job.text == message => Some(&text.galley),
                _ => None,
            })
            .expect("the painted model error");
        assert!(!galley.job.justify);
        assert!(!galley.elided);
        assert_eq!(galley.rows.len() == 1, message == "Offline");
    }
}

#[test]
fn each_model_says_what_it_is_for_and_picking_one_pins_it() {
    let (shell, thread) = shell_with_models(None, &["Alpha", "Beta"]);
    let agent = thread.model_selection.provider_instance_id;
    let mut harness = harness(shell);
    open(&mut harness, "Default model");
    assert!(painted(&harness, "What Beta is for"));
    assert!(painted(&harness, "Default"), "the default model is tagged");
    assert_eq!(
        harness.get_by_label("Alpha").accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True),
        "an unpinned thread ticks the model it will run"
    );

    harness.get_by_label("Beta").click();
    steps(&mut harness, 8);
    assert_eq!(selections(&mut harness), [(agent, Some("beta".to_owned()))]);
    assert!(harness.query_by_label("Agent").is_none(), "picking closes");
}

#[test]
fn picking_the_default_unpins_and_picking_what_is_chosen_changes_nothing() {
    let (shell, thread) = shell_with_models(Some("beta"), &["Alpha", "Beta"]);
    let agent = thread.model_selection.provider_instance_id;
    let mut pinned = harness(shell);
    open(&mut pinned, "Beta");
    open(&mut pinned, "Alpha");
    assert_eq!(selections(&mut pinned), [(agent, None)]);

    let (shell, _) = shell_with_models(None, &["Alpha", "Beta"]);
    let mut unpinned = harness(shell);
    open(&mut unpinned, "Default model");
    open(&mut unpinned, "Alpha");
    assert_eq!(selections(&mut unpinned), []);
}

#[test]
fn models_that_do_not_fit_wait_behind_more_models_and_can_be_searched() {
    let long = "Extra long model name ".repeat(10);
    let names = (0..40)
        .map(|index| format!("Model {index}"))
        .collect::<Vec<_>>();
    let mut all = names.iter().map(String::as_str).collect::<Vec<_>>();
    all.insert(1, &long);
    let (shell, thread) = shell_with_models(Some("model 30"), &all);
    let agent = thread.model_selection.provider_instance_id;
    let mut harness = harness(shell);
    let button = harness.get_by_label("Model 30").rect();
    open(&mut harness, "Model 30");

    // The running model is on the first page even from far down the catalog.
    assert!(harness.get_all_by_label("Model 30").count() > 1);
    assert!(harness.query_by_label("Model 5").is_none());
    assert!(
        harness.get_by_label("Agent").rect().bottom() < button.top(),
        "the menu opens upward, clear of the composer's footer"
    );
    let (clip, name) = harness
        .output()
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.job.text == long => {
                Some((clipped.clip_rect, text.clone()))
            }
            _ => None,
        })
        .expect("the long name was drawn");
    assert!(name.galley.elided);
    assert!(name.visual_bounding_rect().right() <= clip.right());

    open(&mut harness, "More models");
    harness.get_by_role(Role::TextInput).click();
    steps(&mut harness, 3);
    harness.get_by_role(Role::TextInput).type_text("model 39");
    steps(&mut harness, 8);
    open(&mut harness, "Model 39");
    assert_eq!(
        selections(&mut harness),
        [(agent, Some("model 39".to_owned()))]
    );
}

#[test]
fn choosing_an_agent_switches_the_thread_and_keeps_the_menu_for_its_models() {
    let (mut shell, _, _) = shell_with_thread("Agents");
    shell.apply(ClientUpdate::Providers(vec![
        provider("replay", "Replay (offline)"),
        provider("codex", "Codex"),
        provider("factory-droid", "Factory Droid"),
    ]));
    let mut harness = harness(shell);
    harness.get_by_label("Replay (offline)").click();
    steps(&mut harness, 8);
    assert!(
        harness.query_by_label("Effort").is_none(),
        "no levels, no effort row"
    );
    open(&mut harness, "Agent");
    open(&mut harness, "Factory Droid");

    assert_eq!(
        selections(&mut harness),
        [("factory-droid".to_owned(), None)]
    );
    assert!(harness.query_by_label("Agent").is_some(), "the menu stays");
}

#[test]
fn what_was_searched_for_is_gone_the_next_time_the_menu_opens() {
    let names = (0..20)
        .map(|index| format!("Model {index}"))
        .collect::<Vec<_>>();
    let all = names.iter().map(String::as_str).collect::<Vec<_>>();
    let (shell, _) = shell_with_models(None, &all);
    let mut harness = harness(shell);
    open(&mut harness, "Default model");
    open(&mut harness, "More models");
    harness.get_by_role(Role::TextInput).click();
    steps(&mut harness, 3);
    harness.get_by_role(Role::TextInput).type_text("19");
    steps(&mut harness, 8);
    assert!(harness.query_by_label("Model 10").is_none());

    for _ in 0..2 {
        harness.key_press(egui::Key::Escape);
        steps(&mut harness, 5);
    }
    open(&mut harness, "Default model");
    open(&mut harness, "More models");
    harness.get_by_label("Model 4");
}
