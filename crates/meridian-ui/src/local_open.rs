#[cfg(target_os = "macos")]
mod macos;
#[cfg(test)]
mod tests;

use egui::ColorImage;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppKind {
    Ide {
        agent: bool,
    },
    #[cfg_attr(
        not(target_os = "macos"),
        allow(dead_code, reason = "only macOS lists the applications for a type")
    )]
    App,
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
    pub default: usize,
    pub system_default: bool,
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

pub(crate) fn file_manager_name() -> &'static str {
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
