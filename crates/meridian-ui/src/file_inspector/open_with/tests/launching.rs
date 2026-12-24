use super::{app, finder, harness_at, menu_row_rect, selected};
use crate::file_inspector::open_with::*;
use crate::local_open::file_manager_name;
use egui_kittest::kittest::Queryable;
use std::path::PathBuf;
use std::time::Duration;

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
    assert_eq!(
        error,
        format!(
            "Meridian couldn't show the file in {}.",
            file_manager_name()
        )
    );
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

#[cfg(target_os = "macos")]
#[test]
fn discovered_apps_for_an_image_reach_the_menu() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("logo.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    let mut file = selected("logo.png", super::app_set(0, 0));
    file.apps = AppScan::Idle;
    let mut harness = harness_at(Some(root.path().to_owned()), file, vec2(420.0, 520.0));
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
