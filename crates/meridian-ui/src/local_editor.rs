//! Local editor discovery and launching. Names and icons come from the
//! applications registered on the machine; the small capability table only
//! records how known editors accept files and lines.

use egui::ColorImage;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone)]
pub(crate) struct EditorApp {
    pub id: String,
    pub name: String,
    pub bundle_id: Option<String>,
    pub app_path: Option<PathBuf>,
    pub executables: &'static [&'static str],
    pub agent: bool,
    pub goto: bool,
    pub icon: Option<ColorImage>,
}

#[derive(Clone)]
pub(crate) struct EditorSet {
    pub default: usize,
    pub apps: Vec<EditorApp>,
}

impl EditorSet {
    pub(crate) fn default_app(&self) -> Option<&EditorApp> {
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

fn known(bundle: Option<&str>) -> Option<&'static Known> {
    bundle.and_then(|bundle| KNOWN.iter().find(|known| known.bundle == bundle))
}

pub(crate) fn discover(path: &Path) -> Result<EditorSet, String> {
    #[cfg(target_os = "macos")]
    {
        macos::discover(path).or_else(|_| fallback_discover(path))
    }
    #[cfg(not(target_os = "macos"))]
    {
        fallback_discover(path)
    }
}

pub(crate) fn open(path: &Path, line: Option<usize>, app: &EditorApp) -> Result<(), String> {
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

    #[cfg(target_os = "macos")]
    if let Some(bundle) = &app.bundle_id
        && run(Command::new("/usr/bin/open")
            .arg("-b")
            .arg(bundle)
            .arg(path))
    {
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    if let Some(app_path) = &app.app_path
        && run(Command::new("/usr/bin/open")
            .arg("-a")
            .arg(app_path)
            .arg(path))
    {
        return Ok(());
    }

    Err(format!("Meridian couldn't open the file in {}.", app.name))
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

fn fallback_discover(_path: &Path) -> Result<EditorSet, String> {
    let apps: Vec<_> = KNOWN
        .iter()
        .filter(|known| {
            known
                .executables
                .iter()
                .any(|executable| executable_exists(executable))
        })
        .map(|known| EditorApp {
            id: known.bundle.into(),
            name: fallback_name(known.bundle),
            bundle_id: cfg!(target_os = "macos").then(|| known.bundle.into()),
            app_path: None,
            executables: known.executables,
            agent: known.agent,
            goto: known.goto,
            icon: None,
        })
        .collect();
    if apps.is_empty() {
        Err("No local editor was found.".into())
    } else {
        Ok(EditorSet { default: 0, apps })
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
    use super::{EditorApp, EditorSet, KNOWN, fallback_name, known};
    use egui::ColorImage;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSBundle, NSString, NSURL};
    use std::collections::HashSet;

    pub(super) fn discover(path: &std::path::Path) -> Result<EditorSet, String> {
        autoreleasepool(|_| {
            let workspace = NSWorkspace::sharedWorkspace();
            let url = NSURL::from_file_path(path)
                .ok_or_else(|| "The file path isn't valid on this Mac.".to_owned())?;
            let default_url = workspace.URLForApplicationToOpenURL(&url);
            let default_path = default_url.as_ref().and_then(|url| url.to_file_path());
            let urls = workspace.URLsForApplicationsToOpenURL(&url);
            let mut seen = HashSet::new();
            let mut apps = Vec::new();

            // Start with the applications macOS associates with this file type.
            for index in 0..urls.count() {
                let app_url = urls.objectAtIndex(index);
                if let Some((key, app)) = app(&workspace, &app_url)
                    && seen.insert(key)
                {
                    apps.push(app);
                }
            }

            // Editors do not declare every source extension they can open. Add
            // installed editor bundles too so the menu reflects the machine,
            // not merely LaunchServices' document-type registrations.
            for known in KNOWN {
                if seen.contains(known.bundle) {
                    continue;
                }
                let identifier = NSString::from_str(known.bundle);
                if let Some(app_url) = workspace.URLForApplicationWithBundleIdentifier(&identifier)
                    && let Some((key, app)) = app(&workspace, &app_url)
                    && seen.insert(key)
                {
                    apps.push(app);
                }
            }

            if apps.is_empty() {
                return Err("macOS didn't report an application for this file.".into());
            }
            let default = default_path
                .as_ref()
                .and_then(|default| {
                    apps.iter()
                        .position(|app| app.app_path.as_ref().is_some_and(|path| path == default))
                })
                .unwrap_or(0);
            if default != 0 {
                apps.swap(0, default);
            }
            Ok(EditorSet { default: 0, apps })
        })
    }

    fn app(workspace: &NSWorkspace, app_url: &NSURL) -> Option<(String, EditorApp)> {
        let app_path = app_url.to_file_path()?;
        let bundle = NSBundle::bundleWithURL(app_url);
        let bundle_id = bundle
            .as_ref()
            .and_then(|bundle| bundle.bundleIdentifier())
            .map(|identifier| identifier.to_string());
        let key = bundle_id
            .clone()
            .unwrap_or_else(|| app_path.display().to_string());
        // LaunchServices also answers browsers, media players and note-taking
        // apps for plain-text types. This control is an editor picker, so keep
        // only bundles with editor metadata.
        let known = known(bundle_id.as_deref())?;
        let name = bundle
            .as_ref()
            .and_then(|bundle| display_name(bundle))
            .or_else(|| {
                app_path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| fallback_name(&key));
        let icon = app_path.to_str().and_then(|path| icon(workspace, path));
        Some((
            key.clone(),
            EditorApp {
                id: key,
                name,
                bundle_id,
                app_path: Some(app_path),
                executables: known.executables,
                agent: known.agent,
                goto: known.goto,
                icon,
            },
        ))
    }

    fn display_name(bundle: &NSBundle) -> Option<String> {
        ["CFBundleDisplayName", "CFBundleName"]
            .iter()
            .find_map(|key| {
                bundle
                    .objectForInfoDictionaryKey(&NSString::from_str(key))
                    .and_then(|object| object.downcast::<NSString>().ok())
                    .map(|name| name.to_string())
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
        let scale = (128.0 / width.max(height) as f64).min(1.0);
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

    #[cfg(unix)]
    #[test]
    fn open_reports_whether_the_editor_accepts_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let existing = directory.path().join("existing.rs");
        let missing = directory.path().join("missing.rs");
        std::fs::write(&existing, "fn main() {}\n").unwrap();
        let editor = EditorApp {
            id: "test.editor".into(),
            name: "Test Editor".into(),
            bundle_id: None,
            app_path: None,
            executables: &["/usr/bin/stat"],
            agent: false,
            goto: false,
            icon: None,
        };
        assert!(open(&existing, None, &editor).is_ok());
        assert!(open(&missing, None, &editor).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_discovery_has_a_consistent_default_when_available() {
        let path = std::env::temp_dir().join(format!("meridian-editor-{}.rs", std::process::id()));
        std::fs::write(&path, "fn main() {}\n").unwrap();
        if let Ok(editors) = discover(&path) {
            assert!(editors.default < editors.apps.len());
            assert!(editors.apps.iter().all(|editor| !editor.name.is_empty()));
            assert!(
                editors
                    .apps
                    .iter()
                    .all(|editor| known(editor.bundle_id.as_deref()).is_some())
            );
        }
        let _ = std::fs::remove_file(path);
    }
}
