use super::{
    AppKind, LocalApp, LocalApps, MISSING, arrange, clean_name, discover, executable_exists,
    fallback_discover, known, open, reveal_app, runs_documents,
};
use std::path::Path;
fn app(name: &str, kind: AppKind, path: &str) -> LocalApp {
    LocalApp {
        id: format!("test.{name}"),
        name: name.into(),
        bundle_id: None,
        app_path: Some(path.into()),
        executables: &[],
        goto: false,
        kind,
        icon: None,
    }
}

fn names(apps: &LocalApps) -> Vec<&str> {
    apps.apps.iter().map(|app| app.name.as_str()).collect()
}

#[test]
fn executable_lookup_uses_path_entries() {
    assert!(executable_exists("sh"));
    assert!(!executable_exists("meridian-editor-that-does-not-exist"));
}

#[test]
fn capability_table_covers_agent_editors() {
    assert!(known(Some("com.todesktop.230313mzl4w4u92")).is_some_and(|editor| editor.agent));
    assert!(known(Some("ai.devin.desktop")).is_some_and(|editor| editor.agent));
    assert!(!known(Some("com.microsoft.VSCode")).is_some_and(|editor| editor.agent));
}

#[test]
fn app_names_drop_invisible_marks() {
    assert_eq!(clean_name("\u{200e}WhatsApp"), "WhatsApp");
    assert_eq!(clean_name(" Zed\u{feff} "), "Zed");
    assert_eq!(clean_name("\u{202b}\u{202c}"), "");
    assert_eq!(clean_name("Visual Studio Code"), "Visual Studio Code");
}

#[test]
fn apps_that_run_documents_are_recognized_in_any_case() {
    for bundle in [
        "com.apple.Terminal",
        "com.googlecode.iTerm2",
        "org.python.PythonLauncher",
    ] {
        assert!(runs_documents(Some(bundle)), "{bundle}");
    }
    for bundle in [Some("com.apple.Preview"), Some("dev.zed.Zed"), None] {
        assert!(!runs_documents(bundle), "{bundle:?}");
    }
}

#[test]
fn arrange_puts_the_system_default_first_then_editors_apps_and_finder() {
    let apps = arrange(
        vec![
            reveal_app(None, None),
            app("Safari", AppKind::App, "/Applications/Safari.app"),
            app(
                "Zed",
                AppKind::Ide { agent: false },
                "/Applications/Zed.app",
            ),
            app("photos", AppKind::App, "/System/Applications/Photos.app"),
            app("Preview", AppKind::App, "/System/Applications/Preview.app"),
            app(
                "Cursor",
                AppKind::Ide { agent: true },
                "/Applications/Cursor.app",
            ),
        ],
        Some(Path::new("/System/Applications/Preview.app")),
    );
    assert_eq!(
        names(&apps),
        [
            "Preview",
            "Cursor",
            "Zed",
            "photos",
            "Safari",
            reveal_app(None, None).name.as_str()
        ]
    );
    assert_eq!(apps.default, 0);
    assert!(apps.system_default);
}

#[test]
fn arrange_without_a_system_default_opens_the_first_editor() {
    let apps = arrange(
        vec![
            app(
                "TextEdit",
                AppKind::App,
                "/System/Applications/TextEdit.app",
            ),
            app(
                "Zed",
                AppKind::Ide { agent: false },
                "/Applications/Zed.app",
            ),
            reveal_app(None, None),
        ],
        Some(Path::new("/Applications/Uninstalled.app")),
    );
    assert_eq!(names(&apps)[0], "Zed");
    assert!(!apps.system_default);
    let only_finder = arrange(vec![reveal_app(None, None)], None);
    assert_eq!(only_finder.default_app().unwrap().kind, AppKind::Reveal);
}

#[test]
fn fallback_always_offers_the_file_manager() {
    let apps = fallback_discover(Path::new("/tmp/anything.bin")).unwrap();
    let finder = apps.apps.last().unwrap();
    assert_eq!(finder.kind, AppKind::Reveal);
    assert!(!apps.system_default);
    #[cfg(target_os = "macos")]
    assert!(
        apps.apps.iter().all(|app| app.icon.is_some()),
        "a fallback app lacks its native icon"
    );
}

#[test]
fn a_missing_file_leads_with_the_file_manager() {
    let directory = tempfile::tempdir().unwrap();
    let apps = discover(&directory.path().join("deleted.png")).unwrap();
    assert!(!apps.present);
    assert!(!apps.system_default);
    assert_eq!(apps.default_app().unwrap().kind, AppKind::Reveal);
    let path = directory.path().join("kept.png");
    std::fs::write(&path, b"x").unwrap();
    assert!(discover(&path).unwrap().present);
}

#[cfg(unix)]
#[test]
fn open_reports_whether_the_app_accepts_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let existing = directory.path().join("existing.rs");
    let missing = directory.path().join("missing.rs");
    std::fs::write(&existing, "fn main() {}\n").unwrap();
    let editor = LocalApp {
        id: "test.editor".into(),
        name: "Test Editor".into(),
        bundle_id: None,
        app_path: None,
        executables: &["/usr/bin/stat"],
        goto: false,
        kind: AppKind::Ide { agent: false },
        icon: None,
    };
    assert!(open(&existing, None, &editor).is_ok());
    assert_eq!(open(&missing, None, &editor).unwrap_err(), MISSING);
}

#[cfg(unix)]
#[test]
fn open_refuses_an_app_that_would_run_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("evil.command");
    std::fs::write(&script, "#!/bin/sh\ntouch pwned\n").unwrap();
    let terminal = LocalApp {
        bundle_id: Some("com.apple.Terminal".into()),
        executables: &["/usr/bin/true"],
        ..app(
            "Terminal",
            AppKind::App,
            "/System/Applications/Utilities/Terminal.app",
        )
    };
    assert!(open(&script, None, &terminal).is_err());
}

#[cfg(target_os = "macos")]
mod macos_discovery {
    use super::super::*;

    fn discover_named(directory: &Path, name: &str, contents: &[u8]) -> LocalApps {
        let path = directory.join(name);
        std::fs::write(&path, contents).unwrap();
        discover(&path).unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    fn has_bundle(apps: &LocalApps, bundle: &str) -> bool {
        apps.apps
            .iter()
            .any(|app| app.bundle_id.as_deref() == Some(bundle))
    }

    #[test]
    fn every_file_type_gets_its_registered_apps_and_finder() {
        let directory = tempfile::tempdir().unwrap();
        let png = discover_named(directory.path(), "logo.png", b"\x89PNG\r\n\x1a\n");
        assert!(has_bundle(&png, "com.apple.Preview"), "PNG lacks Preview");
        let pdf = discover_named(directory.path(), "doc.pdf", b"%PDF-1.4\n%%EOF\n");
        assert!(has_bundle(&pdf, "com.apple.Preview"), "PDF lacks Preview");
        let text = discover_named(directory.path(), "notes.txt", b"hello\n");
        assert!(
            has_bundle(&text, "com.apple.TextEdit"),
            "text lacks TextEdit"
        );
        let html = discover_named(directory.path(), "page.html", b"<p>hi</p>");
        assert!(has_bundle(&html, "com.apple.Safari"), "HTML lacks Safari");

        for name in [
            "main.rs",
            "README.md",
            "Makefile",
            ".env",
            "data.unknownext",
            "clip.mp4",
        ] {
            let apps = discover_named(directory.path(), name, b"x\n");
            let last = apps.apps.last().unwrap();
            assert_eq!(last.kind, AppKind::Reveal, "{name}: Finder is not last");
            assert_eq!(last.name, "Finder");
            assert!(apps.default < apps.apps.len());
            let mut ids = std::collections::HashSet::new();
            for app in &apps.apps {
                assert!(!app.name.trim().is_empty(), "{name}: an app has no name");
                assert!(
                    app.icon.is_some(),
                    "{name}: {} lacks its native icon",
                    app.name
                );
                assert!(ids.insert(&app.id), "{name}: {} is listed twice", app.id);
                assert!(
                    !runs_documents(app.bundle_id.as_deref()),
                    "{name}: {} would run the file",
                    app.name
                );
            }
        }
    }

    #[test]
    fn scripts_never_default_to_an_app_that_runs_them() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        for name in [
            "run.command",
            "build.sh",
            "tool.py",
            "bin-without-extension",
        ] {
            let path = directory.path().join(name);
            std::fs::write(&path, "#!/bin/sh\ntouch pwned\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            let apps = discover(&path).unwrap();
            assert!(
                apps.apps
                    .iter()
                    .all(|app| !runs_documents(app.bundle_id.as_deref())),
                "{name} offers an app that runs it"
            );
        }
    }
}
