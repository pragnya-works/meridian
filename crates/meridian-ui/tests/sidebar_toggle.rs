//! The left sidebar's collapse toggle, driven through the real shell.

use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{
    InteractionMode, ModelSelection, Project, RuntimeMode, Thread, ThreadState,
};
use meridian_core::ids::{ProjectId, ThreadId};
use meridian_ui::appearance::Appearance;
use meridian_ui::client::ClientUpdate;
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;

const TITLE: &str = "Collapse the sidebar like Devin";
const SIDEBAR_WIDTH: f32 = 268.0;

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
}

fn shell(appearance: Appearance, top_inset: f32) -> Shell {
    let project = Project {
        id: ProjectId::new(),
        title: "Meridian".into(),
        workspace_root: "/tmp/meridian".into(),
        created_at: now(),
        updated_at: now(),
        archived_at: None,
    };
    let thread = Thread {
        id: ThreadId::new(),
        project_id: project.id.clone(),
        title: TITLE.into(),
        title_state: Default::default(),
        model_selection: ModelSelection {
            provider_instance_id: "replay".into(),
            model: None,
            options: Default::default(),
        },
        runtime_mode: RuntimeMode::Auto,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        created_at: now(),
        updated_at: now(),
        archived_at: None,
        queue_paused: false,
        settled_at: None,
        context_usage: None,
        last_provider_instance_id: None,
        agent_session: None,
    };
    let mut shell = Shell::default()
        .with_clock(now())
        .with_appearance(appearance)
        .with_top_inset(top_inset);
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![project]));
    shell.apply(ClientUpdate::Threads(vec![thread.clone()]));
    shell.model.select_thread(thread.id.clone());
    shell.apply(ClientUpdate::ThreadState {
        load_id: 1,
        thread_id: thread.id.clone(),
        state: Box::new(ThreadState {
            thread: Some(thread),
            ..ThreadState::default()
        }),
    });
    shell.take_commands();
    shell
}

/// Steps at 60 fps so the slide's intermediate frames are observable.
fn harness(shell: Shell) -> Harness<'static, Shell> {
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1100.0, 640.0))
        .with_step_dt(1.0 / 60.0)
        // A slide is 0.22 s: 14 frames. `run` failing past 60 means something
        // kept repainting after it ended.
        .with_max_steps(60)
        .build_ui_state(|ui, shell| shell.ui(ui), shell);
    harness.run();
    harness
}

fn sidebar_open(harness: &Harness<'_, Shell>) -> bool {
    harness
        .query_by_role_and_label(Role::Button, "New thread")
        .is_some()
}

fn toggle(harness: &Harness<'_, Shell>) -> egui::Rect {
    harness
        .query_by_role_and_label(Role::Button, "Collapse sidebar")
        .or_else(|| harness.query_by_role_and_label(Role::Button, "Expand sidebar"))
        .expect("the sidebar toggle is always shown")
        .rect()
}

/// The header title; the sidebar row with the same title sits left of it.
fn title_left(harness: &Harness<'_, Shell>) -> f32 {
    harness
        .query_all_by_label(TITLE)
        .map(|node| node.rect().left())
        .fold(f32::MIN, f32::max)
}

#[test]
fn the_toggle_collapses_and_restores_the_sidebar_and_saves_the_choice() {
    let mut harness = harness(shell(Appearance::default(), 0.0));
    assert!(sidebar_open(&harness));
    let open_title = title_left(&harness);
    assert!(open_title >= SIDEBAR_WIDTH, "{open_title}");

    harness
        .get_by_role_and_label(Role::Button, "Collapse sidebar")
        .click();
    // Settling also proves nothing keeps repainting once the slide ends.
    harness.run();
    assert!(!sidebar_open(&harness), "the sidebar is still laid out");
    assert!(harness.state().appearance().sidebar_collapsed);
    let saved = harness.state_mut().take_appearance();
    assert!(saved.is_some_and(|appearance| appearance.sidebar_collapsed));
    assert!(title_left(&harness) < open_title);

    harness
        .get_by_role_and_label(Role::Button, "Expand sidebar")
        .click();
    harness.run();
    assert!(sidebar_open(&harness));
    assert_eq!(title_left(&harness), open_title);
    let saved = harness.state_mut().take_appearance();
    assert!(saved.is_some_and(|appearance| !appearance.sidebar_collapsed));
    assert!(harness.state_mut().take_appearance().is_none());
}

#[test]
fn command_b_toggles_the_sidebar_both_ways() {
    let mut harness = harness(shell(Appearance::default(), 28.0));
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
    harness.run();
    assert!(!sidebar_open(&harness));
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
    harness.run();
    assert!(sidebar_open(&harness));
}

#[test]
fn the_slide_moves_through_intermediate_frames_and_keeps_the_title_clear_of_the_toggle() {
    for top_inset in [0.0, 28.0] {
        let mut harness =
            harness(shell(Appearance::default(), top_inset).with_motion(Motion::Full));
        let fixed = toggle(&harness);
        harness
            .get_by_role_and_label(Role::Button, "Collapse sidebar")
            .click();
        let mut lefts = vec![];
        for _ in 0..30 {
            harness.step();
            assert_eq!(toggle(&harness), fixed, "the toggle moved");
            let title = title_left(&harness);
            assert!(
                title >= fixed.right() + 8.0 - 0.5,
                "the title passed under the toggle: {title} vs {fixed:?}"
            );
            lefts.push(title);
        }
        assert!(
            lefts.windows(2).all(|pair| pair[1] <= pair[0]),
            "the title moved back during the slide: {lefts:?}"
        );
        let distinct = lefts
            .iter()
            .map(|left| left.round() as i32)
            .collect::<std::collections::BTreeSet<_>>();
        assert!(
            distinct.len() >= 5,
            "the sidebar snapped instead of sliding: {lefts:?}"
        );
        assert!(!sidebar_open(&harness));
    }
}

#[test]
fn reduced_motion_collapses_and_restores_the_sidebar_without_sliding() {
    let mut harness = harness(shell(Appearance::default(), 28.0).with_motion(Motion::Reduced));
    let open_title = title_left(&harness);
    harness
        .get_by_role_and_label(Role::Button, "Collapse sidebar")
        .click();
    // The click lands during the first frame, which was already laid out
    // open; the next frame shows the final layout with no frames between.
    harness.step();
    assert_eq!(title_left(&harness), open_title);
    harness.step();
    assert!(!sidebar_open(&harness));
    let collapsed_title = title_left(&harness);
    assert!(collapsed_title < open_title);
    harness.run();
    assert_eq!(
        title_left(&harness),
        collapsed_title,
        "the sidebar kept moving"
    );

    harness
        .get_by_role_and_label(Role::Button, "Expand sidebar")
        .click();
    harness.step();
    harness.step();
    assert!(sidebar_open(&harness));
    assert_eq!(title_left(&harness), open_title);
}

#[test]
fn the_toggle_sits_right_of_the_traffic_lights_on_macos() {
    let harness = harness(shell(Appearance::default(), 28.0));
    let rect = toggle(&harness);
    // Off the main thread AppKit can't be asked, so the standard position
    // applies: the zoom button ends at 60 and centers 14 down.
    assert_eq!(
        rect,
        egui::Rect::from_center_size(egui::pos2(72.0 + 14.0, 14.0), egui::Vec2::splat(28.0))
    );
    // Without a title bar band the toggle shares the brand row.
    let harness_other = self::harness(shell(Appearance::default(), 0.0));
    assert_eq!(
        toggle(&harness_other),
        egui::Rect::from_min_size(egui::pos2(8.0, 12.0), egui::Vec2::splat(28.0))
    );
}

#[test]
fn a_saved_collapsed_sidebar_starts_collapsed_without_animating() {
    let appearance = Appearance {
        sidebar_collapsed: true,
        ..Appearance::default()
    };
    let mut harness = Harness::builder()
        .with_size(egui::vec2(1100.0, 640.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, shell: &mut Shell| shell.ui(ui),
            shell(appearance, 28.0),
        );
    // Font installation takes one discarded pass; then the first frame
    // already shows the final layout.
    harness.step();
    harness.step();
    assert!(!sidebar_open(&harness));
    harness.get_by_role_and_label(Role::Button, "Expand sidebar");
    let toggle = toggle(&harness);
    assert!(title_left(&harness) >= toggle.right() + 8.0 - 0.5);
    assert!(harness.state_mut().take_appearance().is_none());
}

#[test]
fn the_connection_banner_clears_the_toggle_when_collapsed() {
    let appearance = Appearance {
        sidebar_collapsed: true,
        ..Appearance::default()
    };
    let mut shell = shell(appearance, 28.0);
    shell.apply(ClientUpdate::Disconnected);
    let harness = harness(shell);
    let toggle = toggle(&harness);
    let banner = harness
        .get_by_label_contains("Lost connection to the Meridian server")
        .rect();
    assert!(
        banner.left() >= toggle.right() + 8.0 - 0.5,
        "banner text {banner:?} runs under the toggle {toggle:?}"
    );
}
