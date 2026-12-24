mod launching;

use super::*;
use crate::file_inspector::content::{Content, Mode};
use egui::{Align, Layout, Shape};
use egui_kittest::kittest::{NodeT, Queryable};
use std::path::PathBuf;

fn app(name: &str, kind: AppKind) -> LocalApp {
    LocalApp {
        id: format!("test.{name}"),
        name: name.into(),
        bundle_id: None,
        app_path: None,
        executables: &[],
        goto: false,
        kind,
        icon: None,
    }
}

fn finder() -> LocalApp {
    LocalApp {
        id: "com.apple.finder".into(),
        ..app("Finder", AppKind::Reveal)
    }
}

fn app_set(count: usize, default: usize) -> LocalApps {
    let mut apps: Vec<_> = (0..count)
        .map(|index| {
            let kind = match index % 3 {
                0 => AppKind::Ide { agent: true },
                1 => AppKind::App,
                _ => AppKind::Ide { agent: false },
            };
            app(&format!("App {index}"), kind)
        })
        .collect();
    apps.push(finder());
    LocalApps {
        default,
        system_default: true,
        present: true,
        apps,
    }
}

fn selected(path: &str, apps: LocalApps) -> Selected {
    Selected {
        path: path.into(),
        source: None,
        line: None,
        reveal_line: false,
        mode: Mode::File,
        raw: false,
        content: Content::Idle,
        reloading: false,
        opening: None,
        open_error: None,
        apps: AppScan::Ready(apps),
        apps_refresh: None,
        apps_revalidate: false,
        apps_dirty: false,
        app_icons: std::collections::HashMap::new(),
    }
}

fn harness_at(
    root: Option<PathBuf>,
    file: Selected,
    size: Vec2,
) -> egui_kittest::Harness<'static, Selected> {
    let mut styled = false;
    let mut harness = egui_kittest::Harness::builder()
        .with_size(size)
        .build_ui_state(
            move |ui, file: &mut Selected| {
                if !styled {
                    theme::install(ui.ctx());
                    egui_extras::install_image_loaders(ui.ctx());
                    styled = true;
                    ui.ctx().request_discard("installing fonts");
                    return;
                }
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        open_button(ui, file, root.as_deref());
                    });
                });
                open_error(ui, file);
            },
            file,
        );
    harness.run();
    harness
}

fn open_app_menu(path: &str, apps: LocalApps) -> egui_kittest::Harness<'static, Selected> {
    let mut harness = harness_at(
        Some(PathBuf::from("/tmp")),
        selected(path, apps),
        vec2(420.0, 420.0),
    );
    harness
        .get_by_role_and_label(Role::Button, "Choose an app")
        .click();
    harness.run();
    harness.run();
    harness
}

fn text_pos(harness: &egui_kittest::Harness<'_, Selected>, label: &str) -> Option<egui::Pos2> {
    harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Text(text) if text.galley.job.text == label => Some(text.pos),
            _ => None,
        })
}

fn text_width(harness: &egui_kittest::Harness<'_, Selected>, label: &str) -> Option<f32> {
    harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Text(text) if text.galley.job.text == label => Some(text.galley.size().x),
            _ => None,
        })
}

fn menu_popup_rect(harness: &egui_kittest::Harness<'_, Selected>, row: Rect) -> Rect {
    harness
        .ctx
        .memory(|memory| {
            memory
                .areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|layer| layer.order == egui::Order::Foreground)
                .filter_map(|layer| memory.area_rect(layer.id))
                .find(|rect| rect.intersects(row))
        })
        .expect("the app menu surface was not painted")
}

fn menu_row_rect(harness: &egui_kittest::Harness<'_, Selected>, label: &str) -> Rect {
    harness
        .query_all_by_role_and_label(Role::Button, label)
        .map(|node| node.rect())
        .filter(|rect| rect.width() > 100.0)
        .max_by(|a, b| a.bottom().total_cmp(&b.bottom()))
        .unwrap_or_else(|| panic!("the menu row {label} is missing"))
}

fn assert_menu_ends_after_rows(harness: &egui_kittest::Harness<'_, Selected>) {
    let AppScan::Ready(apps) = &harness.state().apps else {
        panic!("the app scan did not stay ready")
    };
    for app in &apps.apps {
        assert!(
            text_pos(harness, &app.name).is_some(),
            "{} was not painted",
            app.name
        );
    }
    let last = apps.apps.last().unwrap();
    let row = menu_row_rect(harness, &action_label(last));
    let popup = menu_popup_rect(harness, row);
    let side_inset = popup.right() - row.right();
    let bottom_inset = popup.bottom() - row.bottom();
    assert!(
        (bottom_inset - side_inset).abs() <= 0.5,
        "menu bottom inset {bottom_inset} differs from its side inset {side_inset}, so a footer section is present"
    );
    let last_text = text_pos(harness, &last.name).unwrap();
    let separator_below_rows = harness
        .output()
        .shapes
        .iter()
        .any(|entry| match &entry.shape {
            Shape::LineSegment { points, .. } => {
                (points[0].y - points[1].y).abs() < 0.01
                    && (points[0].x - points[1].x).abs() > row.width() * 0.5
                    && points[0].y > last_text.y
            }
            _ => false,
        });
    assert!(
        !separator_below_rows,
        "a footer separator is painted below the app rows"
    );
}

#[test]
fn app_menu_ends_after_the_app_rows_for_file_types_and_app_sets() {
    for (path, count, default) in [
        ("src/main.rs", 3, 0),
        ("Makefile", 1, 0),
        (".env", 2, 1),
        ("docs/guide.md", 4, 2),
        ("assets/logo.png", 2, 0),
        ("report.pdf", 0, 0),
    ] {
        let harness = open_app_menu(path, app_set(count, default));
        assert_menu_ends_after_rows(&harness);
    }
}

#[test]
fn menu_labels_each_kind_and_only_the_system_default_as_default() {
    let mut apps = LocalApps {
        default: 0,
        system_default: true,
        present: true,
        apps: vec![
            app("Preview", AppKind::App),
            app("Cursor", AppKind::Ide { agent: true }),
            app("Zed", AppKind::Ide { agent: false }),
            app("Photos", AppKind::App),
            finder(),
        ],
    };
    let harness = open_app_menu("assets/logo.png", apps.clone());
    for label in ["Open in Preview", "Open in Photos", "Reveal in Finder"] {
        menu_row_rect(&harness, label);
    }
    for meta in ["Default", "IDE · Agent", "IDE", "Reveal"] {
        assert!(text_pos(&harness, meta).is_some(), "{meta} is not painted");
    }
    assert!(text_pos(&harness, "App").is_none());

    apps.system_default = false;
    apps.apps.remove(0);
    let harness = open_app_menu("Makefile", apps);
    assert!(text_pos(&harness, "Default").is_none());
    assert!(text_pos(&harness, "IDE · Agent").is_some());
}

#[test]
fn main_button_names_its_action() {
    let harness = harness_at(
        Some(PathBuf::from("/tmp")),
        selected("logo.png", app_set(2, 0)),
        vec2(420.0, 200.0),
    );
    harness.get_by_role_and_label(Role::Button, "Open in App 0");

    let only_finder = LocalApps {
        default: 0,
        system_default: false,
        present: true,
        apps: vec![finder()],
    };
    let harness = harness_at(
        Some(PathBuf::from("/tmp")),
        selected("blob.unknownext", only_finder),
        vec2(420.0, 200.0),
    );
    harness.get_by_role_and_label(Role::Button, "Reveal in Finder");
}

#[test]
fn remote_workspaces_show_a_disabled_control() {
    let harness = harness_at(
        None,
        selected("logo.png", app_set(2, 0)),
        vec2(420.0, 200.0),
    );
    let button = harness.get_by_role_and_label(Role::Button, "Open in a local app");
    assert!(button.accesskit_node().is_disabled());
    assert!(harness.query_by_label("Choose an app").is_none());
}

#[test]
fn long_app_lists_scroll_inside_a_bounded_menu() {
    let harness = open_app_menu("notes.txt", app_set(40, 0));
    let first = menu_row_rect(&harness, "Open in App 0");
    let popup = menu_popup_rect(&harness, first);
    assert!(
        popup.height() <= ROW * 11.0 + 24.0 + 24.0,
        "the menu grew to {} for 41 rows",
        popup.height()
    );
    assert!(
        text_pos(&harness, "App 39").is_none(),
        "rows past the visible ten should not paint until scrolled"
    );
    menu_row_rect(&harness, "Reveal in Finder");
    let mut harness = harness;
    harness.hover_at(first.center());
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -ROW * 60.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    harness.run();
    assert!(
        text_pos(&harness, "App 39").is_some(),
        "the last app is unreachable by scrolling"
    );
    menu_row_rect(&harness, "Reveal in Finder");
}

#[test]
fn long_app_names_stay_inside_their_row() {
    let long = "An Application With A Remarkably Long Display Name That Never Ends";
    let mut apps = app_set(1, 0);
    apps.apps.insert(1, app(long, AppKind::Ide { agent: true }));
    let harness = open_app_menu("main.rs", apps);
    let row = menu_row_rect(&harness, &format!("Open in {long}"));
    let width = text_width(&harness, long).expect("the long name is painted");
    assert!(
        40.0 + width <= row.width() - 10.0,
        "the name ran {width} wide in a {} row",
        row.width()
    );
}
