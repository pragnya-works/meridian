//! The reasoning effort picker: its slider, its way back to the model's
//! default and the light on its highest levels.

use egui::accesskit::Role;
use egui::epaint::{Shape, TextShape};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::Thread;
use meridian_provider::{ModelOption, ReasoningEffortOption};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

mod support;
use support::shell_with_thread;

fn harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .build_ui_state(|ui, shell| shell.ui(ui), shell)
}

fn steps(harness: &mut Harness<'_, Shell>, count: usize) {
    for _ in 0..count {
        harness.step();
    }
}

fn painted_text<'a>(
    harness: &'a Harness<'_, Shell>,
) -> impl Iterator<Item = (&'a TextShape, egui::Rect)> + 'a {
    harness.output().shapes.iter().filter_map(|entry| {
        let Shape::Text(text) = &entry.shape else {
            return None;
        };
        Some((text, entry.clip_rect))
    })
}

fn effort_shell(effort: Option<&str>) -> (Shell, Thread) {
    let (mut shell, _, mut thread) = shell_with_thread("Effort slider");
    if let Some(effort) = effort {
        thread
            .model_selection
            .options
            .insert("effort".to_owned(), serde_json::json!(effort));
    }
    shell.model.threads[0] = thread.clone();
    if let Some(state) = shell.model.thread.as_mut() {
        state.thread = Some(thread.clone());
    }
    shell.apply(ClientUpdate::Models {
        model: None,
        provider_instance_id: thread.model_selection.provider_instance_id.clone(),
        result: Ok(vec![ModelOption {
            id: "test-model".to_owned(),
            name: "Test model".to_owned(),
            is_default: true,
            default_reasoning_effort: Some("medium".to_owned()),
            reasoning_efforts: ["low", "medium", "high", "max"]
                .map(|id| ReasoningEffortOption {
                    id: id.to_owned(),
                    name: Some(format!("{}{}", id[..1].to_uppercase(), &id[1..])),
                    description: format!("{id} reasoning"),
                })
                .to_vec(),
            ..Default::default()
        }]),
    });
    (shell, thread)
}

/// Opens the composer's menu and the effort slider beside it.
fn open_effort(harness: &mut Harness<'_, Shell>) {
    harness
        .get_by_role_and_label(Role::Button, "Default model")
        .click();
    steps(harness, 8);
    harness
        .get_by_role_and_label(Role::Button, "Effort")
        .click();
    steps(harness, 8);
}

fn effort_updates(harness: &mut Harness<'_, Shell>) -> Vec<Option<String>> {
    harness
        .state_mut()
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::UpdateThread(input) => input.model_selection.map(|selection| {
                selection
                    .options
                    .get("effort")
                    .and_then(|value| value.as_str().map(str::to_owned))
            }),
            _ => None,
        })
        .collect()
}

#[test]
fn the_effort_slider_commits_on_release_and_holds_the_choice_until_it_is_confirmed() {
    let (shell, _) = effort_shell(Some("high"));
    let mut harness = harness(shell);
    open_effort(&mut harness);
    let slider = harness.get_by_role(Role::Slider).rect();
    assert_eq!(slider.height(), 28.0);

    let start = slider.left_center() + egui::vec2(14.0 + (slider.width() - 28.0) * 2.0 / 3.0, 0.0);
    let end = slider.left_center() + egui::vec2(20.0, 0.0);
    harness.hover_at(start);
    harness.event(egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    steps(&mut harness, 2);
    for step in 1..=8 {
        harness.hover_at(start.lerp(end, step as f32 / 8.0));
        harness.step();
    }
    assert!(
        effort_updates(&mut harness).is_empty(),
        "dragging alone does not change the thread"
    );
    harness.get_by_label("low reasoning");
    harness.event(egui::Event::PointerButton {
        pos: end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    });
    steps(&mut harness, 2);
    assert_eq!(effort_updates(&mut harness), [Some("low".to_owned())]);
    // A few frames, well inside the window the choice is held for.
    steps(&mut harness, 4);
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Low")
            .accesskit_node()
            .toggled()
            == Some(egui::accesskit::Toggled::True),
        "the choice shows before the thread update arrives"
    );
    let thumb = harness.get_by_role(Role::Slider);
    assert_eq!(thumb.accesskit_node().numeric_value(), Some(0.0));
    steps(&mut harness, 20);
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Max")
            .accesskit_node()
            .toggled()
            == Some(egui::accesskit::Toggled::False)
    );
    assert_eq!(
        harness
            .get_by_role(Role::Slider)
            .accesskit_node()
            .numeric_value(),
        Some(2.0),
        "without a confirming update the thumb returns to the thread's level"
    );

    harness.get_by_role_and_label(Role::Button, "Max").click();
    steps(&mut harness, 3);
    assert_eq!(effort_updates(&mut harness), [Some("max".to_owned())]);
    harness.get_by_label("max reasoning");

    harness
        .get_by_role_and_label(Role::Button, "Model default")
        .click();
    steps(&mut harness, 3);
    assert_eq!(effort_updates(&mut harness), [None]);
}

#[test]
fn an_unchosen_level_rests_on_the_model_default_until_it_is_picked() {
    let (shell, _) = effort_shell(None);
    let mut harness = harness(shell);
    open_effort(&mut harness);
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Model default")
            .accesskit_node()
            .toggled()
            == Some(egui::accesskit::Toggled::True)
    );
    assert_eq!(
        harness
            .get_by_role(Role::Slider)
            .accesskit_node()
            .numeric_value(),
        Some(1.0),
        "the thumb rests on the model's default level"
    );
    harness
        .get_by_role_and_label(Role::Button, "Medium")
        .click();
    steps(&mut harness, 3);
    assert_eq!(
        effort_updates(&mut harness),
        [Some("medium".to_owned())],
        "picking the default's level makes it explicit"
    );
}

/// How soon the last frame asked to be painted again.
fn repaint_delay(harness: &Harness<'_, Shell>) -> std::time::Duration {
    harness.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay
}

#[test]
fn the_top_effort_level_keeps_its_light_moving_unless_motion_is_reduced() {
    for (motion, moves) in [
        (meridian_ui::theme::Motion::Full, true),
        (meridian_ui::theme::Motion::Reduced, false),
    ] {
        let (shell, _) = effort_shell(Some("max"));
        let mut harness = harness(shell.with_motion(motion));
        open_effort(&mut harness);
        steps(&mut harness, 90);
        assert_eq!(
            repaint_delay(&harness) < std::time::Duration::from_millis(100),
            moves,
            "{motion:?}: {:?}",
            repaint_delay(&harness)
        );
    }
}

#[test]
fn an_unpinned_thread_shows_what_it_will_run_and_wraps_the_description_unspaced() {
    let (shell, _) = effort_shell(None);
    let mut harness = harness(shell);
    let trigger = harness.get_by_role_and_label(Role::Button, "Default model");
    assert_eq!(
        trigger.accesskit_node().value().as_deref(),
        Some("Test model · Replay (offline) · Medium")
    );
    for shown in ["Test model", "Medium"] {
        assert!(painted_text(&harness).any(|(text, _)| text.galley.job.text == shown));
    }

    open_effort(&mut harness);
    let (description, _) = painted_text(&harness)
        .find(|(text, _)| text.galley.job.text == "medium reasoning")
        .expect("the level's description");
    assert!(
        !description.galley.job.justify,
        "the menu's justified rows must not space the sentence out"
    );
}
