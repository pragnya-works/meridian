use super::*;
use crate::file_inspector::{Content, Mode};
use egui::Shape;
use egui::{Align, Layout};
use egui_kittest::kittest::{NodeT, Queryable};
use std::path::PathBuf;
use std::time::Duration;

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

/// `count` apps alternating editors and other apps, then Finder.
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
                    // Header trailing controls lay out right to left.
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

    // The first editor stands in when macOS has no default for the type.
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

/// Writes its arguments to `args.txt` beside itself, then exits with `status`.
#[cfg(unix)]
fn recording_app(directory: &Path, name: &str, kind: AppKind, status: u32) -> (LocalApp, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let script = directory.join("record-open");
    let log = directory.join("args.txt");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit {status}\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let executable: &'static str = Box::leak(script.display().to_string().into_boxed_str());
    let executables: &'static [&'static str] = Box::leak(vec![executable].into_boxed_slice());
    (
        LocalApp {
            executables,
            ..app(name, kind)
        },
        log,
    )
}

/// Waits on the launch's own result channel, then hands the same result
/// back so the UI settles it the way a real launch does.
fn finish_launch(harness: &mut egui_kittest::Harness<'_, Selected>) -> Result<(), String> {
    let receiver = harness
        .state_mut()
        .opening
        .take()
        .expect("the click did not start a launch");
    let result = receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("the launch never answered");
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    tx.send(result.clone()).unwrap();
    harness.state_mut().opening = Some(rx);
    harness.run();
    assert!(
        harness.state().opening.is_none(),
        "the launch did not settle"
    );
    result
}

#[cfg(unix)]
fn choose_app_menu_item(harness: &mut egui_kittest::Harness<'_, Selected>, label: &str) {
    harness
        .get_by_role_and_label(Role::Button, "Choose an app")
        .click();
    harness.run();
    harness.run();
    menu_row_rect(harness, label);
    harness
        .get_all_by_role_and_label(Role::Button, label)
        .last()
        .unwrap()
        .click();
    harness.step();
}

#[cfg(unix)]
#[test]
fn choosing_an_app_opens_the_workspace_file_in_it() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("assets")).unwrap();
    std::fs::write(root.path().join("assets/logo.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    let tools = tempfile::tempdir().unwrap();
    let (recorder, log) = recording_app(tools.path(), "Recorder", AppKind::App, 0);
    let apps = LocalApps {
        default: 0,
        system_default: true,
        present: true,
        apps: vec![app("Preview", AppKind::App), recorder, finder()],
    };
    let mut harness = harness_at(
        Some(root.path().to_owned()),
        selected("assets/logo.png", apps),
        vec2(420.0, 420.0),
    );
    choose_app_menu_item(&mut harness, "Open in Recorder");
    assert_eq!(finish_launch(&mut harness), Ok(()));
    assert_eq!(
        std::fs::read_to_string(&log).unwrap().trim_end(),
        root.path().join("assets/logo.png").display().to_string()
    );
    assert!(harness.state().open_error.is_none());
}

#[cfg(unix)]
#[test]
fn choosing_the_file_manager_reveals_the_workspace_file() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("assets")).unwrap();
    let file = root.path().join("assets/logo final å.png");
    std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
    let tools = tempfile::tempdir().unwrap();
    let (revealer, log) = recording_app(tools.path(), "Finder", AppKind::Reveal, 0);
    let apps = LocalApps {
        default: 0,
        system_default: false,
        present: true,
        apps: vec![revealer],
    };
    let mut harness = harness_at(
        Some(root.path().to_owned()),
        selected("assets/logo final å.png", apps),
        vec2(420.0, 420.0),
    );
    choose_app_menu_item(&mut harness, "Reveal in Finder");
    assert_eq!(finish_launch(&mut harness), Ok(()));
    let recorded = std::fs::read_to_string(&log).unwrap();
    #[cfg(target_os = "macos")]
    let expected = format!("-R\n{}", file.display());
    #[cfg(not(target_os = "macos"))]
    let expected = file.parent().unwrap().display().to_string();
    assert_eq!(recorded.trim_end(), expected);
    assert!(harness.state().open_error.is_none());
}

#[cfg(unix)]
#[test]
fn revealing_a_deleted_file_selects_the_nearest_existing_folder() {
    let root = tempfile::tempdir().unwrap();
    let removed = root.path().join("assets/removed");
    std::fs::create_dir_all(&removed).unwrap();
    std::fs::write(removed.join("gone.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    std::fs::remove_dir_all(&removed).unwrap();
    let tools = tempfile::tempdir().unwrap();
    let (revealer, log) = recording_app(tools.path(), "Finder", AppKind::Reveal, 0);
    let apps = LocalApps {
        default: 0,
        system_default: false,
        present: false,
        apps: vec![revealer],
    };
    let mut harness = harness_at(
        Some(root.path().to_owned()),
        selected("assets/removed/gone.png", apps),
        vec2(420.0, 420.0),
    );
    choose_app_menu_item(&mut harness, "Reveal in Finder");
    assert_eq!(finish_launch(&mut harness), Ok(()));
    let recorded = std::fs::read_to_string(&log).unwrap();
    let nearest = root.path().join("assets");
    #[cfg(target_os = "macos")]
    let expected = format!("-R\n{}", nearest.display());
    #[cfg(not(target_os = "macos"))]
    let expected = nearest.display().to_string();
    assert_eq!(recorded.trim_end(), expected);
    assert!(harness.state().open_error.is_none());
}

#[cfg(unix)]
#[test]
fn a_file_manager_launch_failure_is_reported() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("logo.png");
    std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
    let tools = tempfile::tempdir().unwrap();
    let (revealer, log) = recording_app(tools.path(), "Finder", AppKind::Reveal, 1);
    let apps = LocalApps {
        default: 0,
        system_default: false,
        present: true,
        apps: vec![revealer],
    };
    let mut harness = harness_at(
        Some(root.path().to_owned()),
        selected("logo.png", apps),
        vec2(420.0, 200.0),
    );
    harness
        .get_by_role_and_label(Role::Button, "Reveal in Finder")
        .click();
    harness.step();
    let error = finish_launch(&mut harness).unwrap_err();
    assert_eq!(error, "Meridian couldn't show the file in Finder.");
    let recorded = std::fs::read_to_string(&log).unwrap();
    #[cfg(target_os = "macos")]
    let expected = format!("-R\n{}", file.display());
    #[cfg(not(target_os = "macos"))]
    let expected = root.path().display().to_string();
    assert_eq!(recorded.trim_end(), expected);
    harness.get_by_label(&error);
}

#[cfg(unix)]
#[test]
fn a_deleted_file_reports_why_it_did_not_open() {
    let root = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let (recorder, log) = recording_app(tools.path(), "Recorder", AppKind::App, 0);
    let apps = LocalApps {
        default: 0,
        system_default: true,
        present: true,
        apps: vec![recorder, finder()],
    };
    let mut harness = harness_at(
        Some(root.path().to_owned()),
        selected("gone.png", apps),
        vec2(420.0, 200.0),
    );
    harness
        .get_by_role_and_label(Role::Button, "Open in Recorder")
        .click();
    harness.step();
    let error = finish_launch(&mut harness).unwrap_err();
    assert!(error.contains("no longer exists"), "{error}");
    assert!(!log.exists(), "the app was launched for a missing file");
    harness.get_by_label(&error);
}

#[test]
fn a_path_outside_the_workspace_never_launches() {
    let apps = LocalApps {
        default: 0,
        system_default: false,
        present: true,
        apps: vec![finder()],
    };
    let mut harness = harness_at(
        Some(PathBuf::from("/tmp")),
        selected("../etc/hosts", apps),
        vec2(420.0, 200.0),
    );
    harness
        .get_by_role_and_label(Role::Button, "Reveal in Finder")
        .click();
    harness.step();
    assert_eq!(
        finish_launch(&mut harness),
        Err("The file is outside the workspace.".into())
    );
    harness.get_by_label("The file is outside the workspace.");
}

/// The real path: LaunchServices discovery on this Mac feeds the menu.
#[cfg(target_os = "macos")]
#[test]
fn discovered_apps_for_an_image_reach_the_menu() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("logo.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    let mut file = selected("logo.png", app_set(0, 0));
    file.apps = AppScan::Idle;
    let mut harness = harness_at(Some(root.path().to_owned()), file, vec2(420.0, 520.0));
    // The scan may already have settled during the first frames.
    match std::mem::take(&mut harness.state_mut().apps) {
        AppScan::Loading(receiver) => {
            let result = receiver
                .recv_timeout(Duration::from_secs(20))
                .expect("discovery never answered");
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            tx.send(result).unwrap();
            harness.state_mut().apps = AppScan::Loading(rx);
        }
        ready @ AppScan::Ready(_) => harness.state_mut().apps = ready,
        AppScan::Idle | AppScan::Failed => panic!("discovery did not start or failed"),
    }
    harness.run();
    let AppScan::Ready(apps) = &harness.state().apps else {
        panic!("discovery failed")
    };
    assert!(
        apps.apps
            .iter()
            .any(|app| app.bundle_id.as_deref() == Some("com.apple.Preview")),
        "Preview is not offered for a PNG"
    );
    harness
        .get_by_role_and_label(Role::Button, "Choose an app")
        .click();
    harness.run();
    harness.run();
    menu_row_rect(&harness, "Open in Preview");
    menu_row_rect(&harness, "Reveal in Finder");
    for id in ["com.apple.Preview", "com.apple.finder"] {
        assert!(
            harness.state().app_icons.contains_key(id),
            "{id}'s native icon was not uploaded"
        );
    }
}
