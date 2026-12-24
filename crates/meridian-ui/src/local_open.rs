//! Opening workspace files in local applications. Names and icons come from
//! the applications registered on the machine for the file's type, so a PNG
//! offers Preview and Photos, a PDF its viewers and a source file its
//! editors. A small capability table adds editors that don't declare every
//! source type and records how they accept a line; Finder is always offered
//! to reveal the file.

use egui::ColorImage;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppKind {
    /// A code editor from the capability table.
    Ide { agent: bool },
    /// Any other application registered for the file's type.
    #[cfg_attr(
        not(target_os = "macos"),
        allow(dead_code, reason = "only macOS lists the applications for a type")
    )]
    App,
    /// The file manager. Selects the file instead of opening it.
    Reveal,
}

#[derive(Clone)]
pub(crate) struct LocalApp {
    pub id: String,
    pub name: String,
    pub bundle_id: Option<String>,
    pub app_path: Option<PathBuf>,
    pub executables: &'static [&'static str],
    pub goto: bool,
    pub kind: AppKind,
    pub icon: Option<ColorImage>,
}

#[derive(Clone)]
pub(crate) struct LocalApps {
    /// The app the main button opens.
    pub default: usize,
    /// The default is the one the system opens this file type with.
    pub system_default: bool,
    /// The file was on disk when discovered. macOS can't type a missing
    /// file, so its list is not one to cache for the file's type.
    pub present: bool,
    pub apps: Vec<LocalApp>,
}

impl LocalApps {
    pub(crate) fn default_app(&self) -> Option<&LocalApp> {
        self.apps.get(self.default).or_else(|| self.apps.first())
    }
}

struct Known {
    bundle: &'static str,
    executables: &'static [&'static str],
    agent: bool,
    goto: bool,
}

const KNOWN: &[Known] = &[
    Known {
        bundle: "com.microsoft.VSCode",
        executables: &["code"],
        agent: false,
        goto: true,
    },
    Known {
        bundle: "com.todesktop.230313mzl4w4u92",
        executables: &["cursor"],
        agent: true,
        goto: true,
    },
    Known {
        bundle: "ai.devin.desktop",
        executables: &[],
        agent: true,
        goto: false,
    },
    Known {
        bundle: "com.exafunction.windsurf",
        executables: &["windsurf"],
        agent: true,
        goto: true,
    },
    Known {
        bundle: "com.visualstudio.code.oss",
        executables: &["codium"],
        agent: false,
        goto: true,
    },
    Known {
        bundle: "dev.zed.Zed",
        executables: &["zed"],
        agent: false,
        goto: false,
    },
    Known {
        bundle: "com.jetbrains.intellij",
        executables: &["idea"],
        agent: false,
        goto: false,
    },
    Known {
        bundle: "com.jetbrains.pycharm",
        executables: &["pycharm"],
        agent: false,
        goto: false,
    },
    Known {
        bundle: "com.jetbrains.WebStorm",
        executables: &["webstorm"],
        agent: false,
        goto: false,
    },
    Known {
        bundle: "com.jetbrains.CLion",
        executables: &["clion"],
        agent: false,
        goto: false,
    },
    Known {
        bundle: "com.jetbrains.goland",
        executables: &["goland"],
        agent: false,
        goto: false,
    },
    Known {
        bundle: "com.jetbrains.rustrover",
        executables: &["rustrover"],
        agent: false,
        goto: false,
    },
    Known {
        bundle: "com.apple.dt.Xcode",
        executables: &[],
        agent: false,
        goto: false,
    },
    Known {
        bundle: "com.sublimetext.4",
        executables: &["subl"],
        agent: false,
        goto: false,
    },
];

/// Applications that run the document they are given instead of showing it.
/// An agent can write a `.command`, `.sh`, `.py` or `.jar` file, and opening
/// it in one of these would execute it, so they are never offered.
const RUNS_DOCUMENTS: &[&str] = &[
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "dev.warp.Warp-Stable",
    "dev.warp.Warp",
    "com.mitchellh.ghostty",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "io.alacritty",
    "com.github.wez.wezterm",
    "co.zeit.hyper",
    "com.apple.JavaLauncher",
    "com.apple.JarLauncher",
    "org.python.PythonLauncher",
    "com.apple.ScriptMenuApp",
    "com.apple.automator.runner",
];

const FINDER: &str = "com.apple.finder";
#[cfg(target_os = "macos")]
const REVEAL_EXECUTABLES: &[&str] = &["/usr/bin/open"];
#[cfg(not(target_os = "macos"))]
const REVEAL_EXECUTABLES: &[&str] = &["xdg-open"];

#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "only macOS names applications by bundle")
)]
fn known(bundle: Option<&str>) -> Option<&'static Known> {
    bundle.and_then(|bundle| KNOWN.iter().find(|known| known.bundle == bundle))
}

fn runs_documents(bundle: Option<&str>) -> bool {
    bundle.is_some_and(|bundle| {
        RUNS_DOCUMENTS
            .iter()
            .any(|blocked| blocked.eq_ignore_ascii_case(bundle))
    })
}

const MISSING: &str = "The file no longer exists. It may have been moved or deleted.";

pub(crate) fn discover(path: &Path) -> Result<LocalApps, String> {
    #[cfg(target_os = "macos")]
    let mut apps = macos::discover(path).or_else(|_| fallback_discover(path))?;
    #[cfg(not(target_os = "macos"))]
    let mut apps = fallback_discover(path)?;
    if !path.try_exists().unwrap_or(true) {
        // A deleted file can't open anywhere, but Finder can still show
        // the folder it was in, so that becomes the main action.
        apps.present = false;
        apps.system_default = false;
        if let Some(reveal) = apps.apps.iter().position(|app| app.kind == AppKind::Reveal) {
            apps.default = reveal;
        }
    }
    Ok(apps)
}

pub(crate) fn open(path: &Path, line: Option<usize>, app: &LocalApp) -> Result<(), String> {
    if app.kind == AppKind::Reveal {
        return reveal(path, app);
    }
    if !path.try_exists().unwrap_or(true) {
        return Err(MISSING.into());
    }
    if runs_documents(app.bundle_id.as_deref()) {
        return Err(format!(
            "{} would run the file instead of opening it.",
            app.name
        ));
    }

    if app.goto
        && let Some(line) = line
        && !path.as_os_str().as_encoded_bytes().contains(&b':')
    {
        let target = format!("{}:{line}", path.display());
        for executable in app.executables {
            if run(Command::new(executable).arg("--goto").arg(&target)) {
                return Ok(());
            }
        }
    }

    for executable in app.executables {
        if run(Command::new(executable).arg(path)) {
            return Ok(());
        }
    }

    // The exact bundle the menu showed first, then whichever copy macOS
    // resolves for its identifier.
    #[cfg(target_os = "macos")]
    if let Some(app_path) = &app.app_path
        && run(Command::new("/usr/bin/open")
            .arg("-a")
            .arg(app_path)
            .arg(path))
    {
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    if let Some(bundle) = &app.bundle_id
        && run(Command::new("/usr/bin/open")
            .arg("-b")
            .arg(bundle)
            .arg(path))
    {
        return Ok(());
    }

    Err(format!("Meridian couldn't open the file in {}.", app.name))
}

/// Shows the file selected in the file manager. A file that is gone reveals
/// the nearest folder that still exists, so a deleted file's row still leads
/// somewhere useful.
fn reveal(path: &Path, app: &LocalApp) -> Result<(), String> {
    let target = path
        .ancestors()
        .find(|candidate| candidate.symlink_metadata().is_ok())
        .ok_or_else(|| MISSING.to_owned())?;
    let executables = if app.executables.is_empty() {
        REVEAL_EXECUTABLES
    } else {
        app.executables
    };
    #[cfg(target_os = "macos")]
    // `-R` selects the item in its folder and never launches it, even when
    // the item is itself an app bundle.
    let shown = executables
        .iter()
        .any(|executable| run(Command::new(executable).arg("-R").arg(target)));
    #[cfg(not(target_os = "macos"))]
    let shown = {
        let folder = if target.is_dir() {
            target
        } else {
            target.parent().unwrap_or(target)
        };
        executables
            .iter()
            .any(|executable| run(Command::new(executable).arg(folder)))
    };
    if shown {
        Ok(())
    } else {
        Err(format!(
            "Meridian couldn't show the file in {}.",
            file_manager_name()
        ))
    }
}

/// Bundle names can carry invisible direction marks (WhatsApp ships
/// `\u{200e}WhatsApp`), which would misplace the name when sorted and
/// compared. Drop format and control characters and trim the rest.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn file_manager_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Finder"
    } else {
        "the file manager"
    }
}

fn run(command: &mut Command) -> bool {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|mut child| child.wait())
        .is_ok_and(|status| status.success())
}

fn executable_exists(executable: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|directory| {
            let path = directory.join(executable);
            path.is_file()
        })
    })
}

fn reveal_app(icon: Option<ColorImage>, app_path: Option<PathBuf>) -> LocalApp {
    LocalApp {
        id: FINDER.into(),
        name: if cfg!(target_os = "macos") {
            "Finder".into()
        } else {
            "File Manager".into()
        },
        bundle_id: cfg!(target_os = "macos").then(|| FINDER.into()),
        app_path,
        executables: &[],
        goto: false,
        kind: AppKind::Reveal,
        icon,
    }
}

/// Orders the menu: the system default first, then editors, then every
/// other app by name, with the file manager last. The main button opens the
/// system default, or the first app when the system has none.
fn arrange(mut apps: Vec<LocalApp>, system_default: Option<&Path>) -> LocalApps {
    let is_default = |app: &LocalApp| {
        system_default.is_some_and(|default| app.app_path.as_deref() == Some(default))
    };
    apps.sort_by_cached_key(|app| {
        let rank = match app.kind {
            _ if is_default(app) => 0,
            AppKind::Ide { .. } => 1,
            AppKind::App => 2,
            AppKind::Reveal => 3,
        };
        (rank, app.name.to_lowercase())
    });
    let system_default = apps.first().is_some_and(is_default);
    LocalApps {
        default: 0,
        system_default,
        present: true,
        apps,
    }
}

fn fallback_discover(_path: &Path) -> Result<LocalApps, String> {
    let mut apps: Vec<_> = KNOWN
        .iter()
        .filter(|known| {
            known
                .executables
                .iter()
                .any(|executable| executable_exists(executable))
        })
        .map(|known| {
            let (app_path, icon) = native(known.bundle).unzip();
            LocalApp {
                id: known.bundle.into(),
                name: fallback_name(known.bundle),
                bundle_id: cfg!(target_os = "macos").then(|| known.bundle.into()),
                app_path,
                executables: known.executables,
                goto: known.goto,
                kind: AppKind::Ide { agent: known.agent },
                icon: icon.flatten(),
            }
        })
        .collect();
    let (finder, finder_icon) = native(FINDER).unzip();
    apps.push(reveal_app(finder_icon.flatten(), finder));
    Ok(arrange(apps, None))
}

/// The installed bundle and its own icon, so even the fallback list shows
/// each app as the system does.
fn native(bundle: &str) -> Option<(PathBuf, Option<ColorImage>)> {
    #[cfg(target_os = "macos")]
    {
        macos::native(bundle)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bundle;
        None
    }
}

fn fallback_name(bundle: &str) -> String {
    match bundle {
        "com.microsoft.VSCode" => "Visual Studio Code",
        "com.todesktop.230313mzl4w4u92" => "Cursor",
        "ai.devin.desktop" => "Devin",
        "com.exafunction.windsurf" => "Devin",
        "com.visualstudio.code.oss" => "VSCodium",
        "dev.zed.Zed" => "Zed",
        "com.jetbrains.intellij" => "IntelliJ IDEA",
        "com.jetbrains.pycharm" => "PyCharm",
        "com.jetbrains.WebStorm" => "WebStorm",
        "com.jetbrains.CLion" => "CLion",
        "com.jetbrains.goland" => "GoLand",
        "com.jetbrains.rustrover" => "RustRover",
        "com.apple.dt.Xcode" => "Xcode",
        "com.sublimetext.4" => "Sublime Text",
        _ => bundle,
    }
    .into()
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{
        AppKind, FINDER, KNOWN, LocalApp, LocalApps, arrange, fallback_name, known, reveal_app,
        runs_documents,
    };
    use egui::ColorImage;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSBundle, NSString, NSURL};
    use std::collections::HashSet;
    use std::path::Path;

    pub(super) fn discover(path: &Path) -> Result<LocalApps, String> {
        autoreleasepool(|_| {
            let workspace = NSWorkspace::sharedWorkspace();
            let url = NSURL::from_file_path(path)
                .ok_or_else(|| "The file path isn't valid on this Mac.".to_owned())?;
            let default_path = workspace
                .URLForApplicationToOpenURL(&url)
                .and_then(|url| url.to_file_path());
            let mut seen = HashSet::new();
            let mut apps = Vec::new();

            // The system default leads so a duplicate copy of the same
            // bundle elsewhere on disk can't displace it.
            if let Some(default) = &default_path
                && let Some(default_url) = NSURL::from_file_path(default)
                && let Some(app) = app(&workspace, &default_url)
                && seen.insert(app.id.clone())
            {
                apps.push(app);
            }

            // Every application macOS associates with this file type.
            let urls = workspace.URLsForApplicationsToOpenURL(&url);
            for index in 0..urls.count() {
                if let Some(app) = app(&workspace, &urls.objectAtIndex(index))
                    && seen.insert(app.id.clone())
                {
                    apps.push(app);
                }
            }

            // Editors do not declare every source extension they can open.
            // Add installed editor bundles too so the menu reflects the
            // machine, not merely LaunchServices' document-type registrations.
            for known in KNOWN {
                if seen.contains(known.bundle) {
                    continue;
                }
                let identifier = NSString::from_str(known.bundle);
                if let Some(app_url) = workspace.URLForApplicationWithBundleIdentifier(&identifier)
                    && let Some(app) = app(&workspace, &app_url)
                    && seen.insert(app.id.clone())
                {
                    apps.push(app);
                }
            }

            let (finder, finder_icon) = installed(&workspace, FINDER).unzip();
            apps.push(reveal_app(finder_icon.flatten(), finder));
            Ok(arrange(apps, default_path.as_deref()))
        })
    }

    /// Where an installed bundle lives and the icon macOS shows for it.
    fn installed(
        workspace: &NSWorkspace,
        bundle: &str,
    ) -> Option<(std::path::PathBuf, Option<ColorImage>)> {
        let path = workspace
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle))?
            .to_file_path()?;
        let icon = path.to_str().and_then(|path| icon(workspace, path));
        Some((path, icon))
    }

    /// [`installed`] for callers outside an AppKit discovery.
    pub(super) fn native(bundle: &str) -> Option<(std::path::PathBuf, Option<ColorImage>)> {
        autoreleasepool(|_| installed(&NSWorkspace::sharedWorkspace(), bundle))
    }

    fn app(workspace: &NSWorkspace, app_url: &NSURL) -> Option<LocalApp> {
        let app_path = app_url.to_file_path()?;
        // LaunchServices still answers for copies sitting in the Trash.
        if app_path
            .components()
            .any(|component| component.as_os_str() == ".Trash")
        {
            return None;
        }
        let bundle = NSBundle::bundleWithURL(app_url);
        let bundle_id = bundle
            .as_ref()
            .and_then(|bundle| bundle.bundleIdentifier())
            .map(|identifier| identifier.to_string());
        // Finder opens a document with its default app, which can be one
        // that runs it; the menu's Finder entry only reveals.
        if runs_documents(bundle_id.as_deref())
            || bundle_id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(FINDER))
        {
            return None;
        }
        let id = bundle_id
            .clone()
            .unwrap_or_else(|| app_path.display().to_string());
        let known = known(bundle_id.as_deref());
        let name = bundle
            .as_ref()
            .and_then(|bundle| display_name(bundle))
            .or_else(|| {
                app_path
                    .file_stem()
                    .map(|stem| super::clean_name(&stem.to_string_lossy()))
                    .filter(|name| !name.is_empty())
            })
            .unwrap_or_else(|| fallback_name(&id));
        let icon = app_path.to_str().and_then(|path| icon(workspace, path));
        Some(LocalApp {
            id,
            name,
            bundle_id,
            app_path: Some(app_path),
            executables: known.map_or(&[], |known| known.executables),
            goto: known.is_some_and(|known| known.goto),
            kind: known.map_or(AppKind::App, |known| AppKind::Ide { agent: known.agent }),
            icon,
        })
    }

    fn display_name(bundle: &NSBundle) -> Option<String> {
        ["CFBundleDisplayName", "CFBundleName"]
            .iter()
            .find_map(|key| {
                bundle
                    .objectForInfoDictionaryKey(&NSString::from_str(key))
                    .and_then(|object| object.downcast::<NSString>().ok())
                    .map(|name| super::clean_name(&name.to_string()))
                    .filter(|name| !name.is_empty())
            })
    }

    fn icon(workspace: &NSWorkspace, path: &str) -> Option<ColorImage> {
        use objc2_core_graphics::{CGContext, CGImage};

        let image = workspace.iconForFile(&NSString::from_str(path));
        // SAFETY: the icon object is valid, a null proposed-rect pointer requests the native
        // representation, and passing no context or hints mutates no caller-owned memory.
        let cg = unsafe {
            image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None)
        }?;
        let width = CGImage::width(Some(&cg));
        let height = CGImage::height(Some(&cg));
        if width == 0 || height == 0 {
            return None;
        }
        // Menu rows paint icons at 18pt; 64px covers a 3x display.
        let scale = (64.0 / width.max(height) as f64).min(1.0);
        let width = (width as f64 * scale).round().max(1.0) as usize;
        let height = (height as f64 * scale).round().max(1.0) as usize;
        crate::preview::macos::raster(width, height, |context, rect| {
            CGContext::draw_image(Some(context), rect, Some(&cg));
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            // Proves the guard runs before any launch is attempted.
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

        /// Drives LaunchServices on this Mac. Preview, TextEdit, Safari and
        /// Finder ship with every macOS install, so they anchor the checks.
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
}
