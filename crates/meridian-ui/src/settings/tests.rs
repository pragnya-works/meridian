use super::updates::updates_page;
use super::{MAX_WIDTH, NAV_GAP, NAV_WIDTH, Settings, UPDATE_WIDTH};
use crate::appearance::Appearance;
use crate::client::ClientUpdate;
use crate::update::Updates;
use crate::{theme, widgets};
use egui::{Rect, Role, Shape, Theme, vec2};
use egui_kittest::kittest::Queryable;
use meridian_update::identity::Identity;
use meridian_update::manifest::Release;
use meridian_update::state::UpdateState;

fn release() -> Release {
    Release {
        tag: "v0.1.0-preview.181".into(),
        version: "0.1.0-preview.181".into(),
        build: 181,
        sha256: [0; 32],
        bytes: 52_000_000,
        signature: [0; 64],
    }
}

fn updates(state: UpdateState) -> Updates {
    let mut updates = Updates::new(Some(Identity {
        bundle: "/Applications/Meridian.app".into(),
        bundle_id: "io.github.shubho0908.meridian".into(),
        build: 180,
        version: "0.1.0".into(),
    }));
    updates.apply(state);
    updates
}

fn page_harness(updates: Updates) -> egui_kittest::Harness<'static, Updates> {
    let mut styled = false;
    let mut harness = egui_kittest::Harness::builder()
        .with_size(vec2(520.0, 420.0))
        .build_ui_state(
            move |ui, updates: &mut Updates| {
                if !styled {
                    theme::install(ui.ctx());
                    styled = true;
                    ui.ctx().request_discard("installing fonts");
                    return;
                }
                updates_page(ui, updates);
            },
            updates,
        );
    harness.run();
    harness
}

fn card_rect(harness: &egui_kittest::Harness<'_, Updates>) -> Rect {
    harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Rect(rect) if rect.fill == theme::surface() && rect.rect.width() >= 300.0 => {
                Some(rect.rect)
            }
            _ => None,
        })
        .expect("the updates card")
}

struct Dialog {
    settings: Settings,
    appearance: Appearance,
    updates: Updates,
    styled: bool,
}

fn dialog(updates: Updates) -> egui_kittest::Harness<'static, Dialog> {
    let dialog = Dialog {
        settings: Settings::default(),
        appearance: Appearance::default(),
        updates,
        styled: false,
    };
    let mut harness = egui_kittest::Harness::builder()
        .with_size(vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, dialog: &mut Dialog| {
                let context = &ui.ctx().clone();
                if !dialog.styled {
                    theme::install(context);
                    dialog.styled = true;
                    context.request_discard("installing fonts");
                    return;
                }
                let areas = widgets::AreaSizes::capture(context);
                dialog.settings.show(
                    context,
                    &mut dialog.appearance,
                    Theme::Dark,
                    true,
                    &mut dialog.updates,
                );
                areas.settle(context);
            },
            dialog,
        );
    settle(&mut harness);
    harness
}

fn settle(harness: &mut egui_kittest::Harness<'_, Dialog>) {
    for _ in 0..90 {
        harness.step();
    }
}

fn dialog_rect(harness: &egui_kittest::Harness<'_, Dialog>) -> Rect {
    let layer = harness.state().settings.layer.expect("the dialog is open");
    harness
        .ctx
        .memory(|memory| memory.area_rect(layer.id))
        .expect("the dialog has a rect")
}

fn switch(harness: &mut egui_kittest::Harness<'_, Dialog>, section: &str) -> Vec<Rect> {
    harness.get_by_role_and_label(Role::Button, section).click();
    let screen = harness.ctx.content_rect().center();
    (0..60)
        .map(|frame| {
            harness.step();
            let rect = dialog_rect(harness);
            assert_eq!(
                harness.output().platform_output.num_completed_passes,
                1,
                "{section} frame {frame} redid its layout"
            );
            let drift = (rect.center() - screen).abs().max_elem();
            assert!(
                drift <= 0.5,
                "{section} frame {frame} drifted off center: {rect:?}"
            );
            rect
        })
        .collect()
}

fn glides(values: &[f32]) -> bool {
    let end = *values.last().unwrap();
    let start = values[0];
    let between = values
        .iter()
        .filter(|value| (**value - start).abs() > 1.0 && (**value - end).abs() > 1.0)
        .count();
    between >= 3
        && values
            .windows(2)
            .all(|pair| (pair[1] - end).abs() <= (pair[0] - end).abs() + 0.01)
}

fn inventory(names: &[&str]) -> meridian_provider::agents::AgentInventory {
    use meridian_provider::agents::{AgentInventory, AgentOrigin, AgentRecord};
    AgentInventory {
        warning: None,
        agents: names
            .iter()
            .map(|name| AgentRecord {
                id: name.to_lowercase(),
                name: (*name).into(),
                origin: AgentOrigin::Preset,
                protocol: meridian_provider::catalog::Protocol::Acp,
                enabled: true,
                ready: true,
                status: "Ready".into(),
                command: name.to_lowercase(),
                args: vec![],
                install_hint: String::new(),
                resolved_path: Some(format!("/usr/local/bin/{}", name.to_lowercase())),
                editable: false,
                removable: false,
            })
            .collect(),
    }
}

#[test]
fn the_dialog_glides_to_fit_each_section_and_back() {
    let mut harness = dialog(updates(UpdateState::Current { build: 180 }));
    let theme = dialog_rect(&harness);
    let chrome = theme.width() - (MAX_WIDTH);

    let frames = switch(&mut harness, "Updates");
    let widths: Vec<f32> = frames.iter().map(Rect::width).collect();
    let heights: Vec<f32> = frames.iter().map(Rect::height).collect();
    assert!(glides(&widths), "{widths:?}");
    assert!(glides(&heights), "{heights:?}");
    let compact = *frames.last().unwrap();
    assert_eq!(compact.width(), NAV_WIDTH + NAV_GAP + UPDATE_WIDTH + chrome);
    let card = harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Rect(rect) if rect.fill == theme::surface() => Some(rect.rect),
            _ => None,
        })
        .expect("the updates card");
    assert_eq!(card.width(), UPDATE_WIDTH);
    assert!((compact.right() - card.right() - chrome / 2.0).abs() < 0.5);
    assert!((compact.bottom() - card.bottom() - chrome / 2.0).abs() < 0.5);
    let check = harness
        .get_by_role_and_label(Role::Button, "Check for updates")
        .rect();
    assert!((check.center().x - card.center().x).abs() < 1.0);

    let waiting = *switch(&mut harness, "Agents").last().unwrap();
    assert_eq!(waiting.width(), theme.width());
    assert_eq!(waiting.height(), compact.height());
    harness
        .state_mut()
        .settings
        .apply(&ClientUpdate::AgentsChanged {
            kind: crate::client::AgentChange::Reload,
            result: Ok(inventory(&["Codex", "Kiro", "Goose", "Devin", "Amp"])),
        });
    let frames: Vec<Rect> = (0..60)
        .map(|_| {
            harness.step();
            dialog_rect(&harness)
        })
        .collect();
    let heights: Vec<f32> = frames.iter().map(Rect::height).collect();
    assert!(glides(&heights), "{heights:?}");
    let agents = *frames.last().unwrap();
    assert!(agents.height() > compact.height() && agents.height() < theme.height());
    let last_row = harness.get_by_label("Amp").rect();
    assert!(
        last_row.bottom() < agents.bottom() - chrome / 2.0,
        "the whole list shows without scrolling"
    );

    let frames = switch(&mut harness, "Theme");
    assert_eq!(*frames.last().unwrap(), theme);
}

#[test]
fn a_manual_update_centers_both_actions_and_a_download_shows_progress() {
    let manual = page_harness(updates(UpdateState::Manual { release: release() }));
    let card = card_rect(&manual);
    let download = manual
        .get_by_role_and_label(Role::Button, "Download")
        .rect();
    let check = manual
        .get_by_role_and_label(Role::Button, "Check for updates")
        .rect();
    assert!(
        ((download.left() + check.right()) / 2.0 - card.center().x).abs() < 1.0,
        "download {download:?} check {check:?} card {card:?}"
    );
    assert!(card.contains_rect(download) && card.contains_rect(check));

    let downloading = page_harness(updates(UpdateState::Downloading {
        release: release(),
        received: 26_000_000,
    }));
    let card = card_rect(&downloading);
    let progress = downloading
            .output()
            .shapes
            .iter()
            .any(|entry| matches!(&entry.shape, Shape::Rect(rect) if rect.fill == theme::accent() && card.contains_rect(rect.rect)));
    assert!(
        progress,
        "download progress was not painted inside the card"
    );
}
