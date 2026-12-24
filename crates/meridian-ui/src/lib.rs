//! Native Meridian desktop UI.

mod add_project;
mod agents;
pub mod appearance;
pub mod attachments;
mod chrome;
pub mod client;
pub mod composer;
mod context_usage;
mod custom_models;
mod deletion;
mod diff;
mod effort;
mod effort_field;
mod emoji;
pub mod file_inspector;
mod local_open;
mod markdown;
pub mod model;
mod palette;
mod pickers;
mod plan_dock;
pub mod preview;
mod queue_edit;
pub mod revert;
mod selection;
mod settings;
pub mod shell;
pub mod sidebar;
mod terminal;
pub mod theme;
pub mod timeline;
mod tokenizer;
mod update;
mod user_input;
pub mod widgets;

use client::{ClientUpdate, UiClient};
use shell::Shell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where the UI finds its server. `meridian ui` starts one in-process and
/// passes its loopback address and a per-launch token.
pub struct ServerConnection {
    pub url: String,
    pub auth_token: String,
}

fn native_options() -> eframe::NativeOptions {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/app-icon.png"))
        .expect("embedded Meridian app icon is a valid PNG");
    let macos = cfg!(target_os = "macos");
    eframe::NativeOptions {
        clipboard_shortcuts: !macos,
        viewport: egui::ViewportBuilder::default()
            .with_title("Meridian")
            .with_icon(icon)
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([860.0, 560.0])
            .with_fullsize_content_view(macos)
            .with_titlebar_shown(!macos)
            .with_title_shown(!macos),
        ..Default::default()
    }
}

/// Says why the window could not open, and returns once the user has read it.
pub fn show_startup_error(reason: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Meridian could not open")
        .set_description(reason)
        .show();
}

/// Opens the window. `appearance_file` holds the user's theme settings and
/// is created on the first change.
pub fn run(server: ServerConnection, appearance_file: PathBuf) -> eframe::Result<()> {
    let (appearance, load_error) = match appearance::load(&appearance_file) {
        Ok(appearance) => (appearance, None),
        Err(error) => {
            tracing::warn!(%error, "using the default appearance");
            (appearance::Appearance::default(), Some(error))
        }
    };
    // Load the reference vocabulary while the window starts.
    std::thread::spawn(tokenizer::load);
    eframe::run_native(
        "Meridian",
        native_options(),
        Box::new(move |creation| {
            let context = creation.egui_ctx.clone();
            let client = UiClient::connect(
                server.url.clone(),
                server.auth_token.clone(),
                Arc::new(move || context.request_repaint()),
            );
            #[cfg(target_os = "macos")]
            let (updater, update_identity) = spawn_updater(&creation.egui_ctx);
            #[cfg(not(target_os = "macos"))]
            let (updater, update_identity): (
                Option<meridian_update::service::Updater>,
                _,
            ) = (None, None);
            let mut shell = Shell::default()
                .with_updates(update::Updates::new(update_identity))
                .with_appearance(appearance)
                .with_local_apps(true)
                .with_motion(theme::Motion::System)
                .with_attachment_server(&server.url, server.auth_token)
                .with_top_inset(if cfg!(target_os = "macos") { 28.0 } else { 0.0 })
                .with_folder_picker(Box::new(|| {
                    rfd::FileDialog::new()
                        .set_title("Add project folder")
                        .pick_folder()
                }))
                .with_file_picker(Box::new(|| {
                    rfd::FileDialog::new()
                        .set_title("Attach files")
                        .pick_files()
                        .unwrap_or_default()
                }));
            if let Some(error) = load_error {
                shell.apply(ClientUpdate::Error(format!(
                    "Appearance settings could not be read, so Meridian is using its defaults. {error}"
                )));
            } else if let Some(notice) = take_crash_notice(&appearance_file) {
                shell.apply(ClientUpdate::Error(notice));
            }
            Ok(Box::new(MeridianApp {
                client,
                shell,
                updater,
                appearance_file,
            }))
        }),
    )
}

/// Returns a once-only local crash notice and marks the newest report as seen.
/// Nothing is uploaded; the path is shown so the user can inspect or share it.
fn take_crash_notice(appearance_file: &Path) -> Option<String> {
    let folder = appearance_file.parent()?.join("crashes");
    let mut reports = std::fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "txt"))
        .collect::<Vec<_>>();
    reports.sort();
    let report = reports.pop()?;
    let seen = report.with_extension("seen");
    if std::fs::rename(&report, &seen).is_err() {
        return None;
    }
    Some(format!(
        "Meridian closed unexpectedly last time. A local crash report is at {}. Nothing was sent anywhere; review it and share it manually only if you choose to.",
        seen.display()
    ))
}

/// Time per frame for applying client updates before painting.
const UPDATE_BUDGET: std::time::Duration = std::time::Duration::from_millis(8);

struct MeridianApp {
    client: UiClient,
    shell: Shell,
    updater: Option<meridian_update::service::Updater>,
    appearance_file: PathBuf,
}

/// Starts the self-updater for a released build running from its bundle.
/// Anything else — a cargo build, a binary on a path — gets no updater and
/// no update UI at all.
#[cfg(target_os = "macos")]
fn spawn_updater(
    context: &egui::Context,
) -> (
    Option<meridian_update::service::Updater>,
    Option<meridian_update::identity::Identity>,
) {
    use meridian_update::service::{UpdateConfig, Updater};

    let Some(identity) = meridian_update::identity::current() else {
        return (None, None);
    };
    // A zero build is an unpackaged local install: no comparison is
    // meaningful, so updates stay entirely out of the UI.
    if identity.build == 0 {
        return (None, None);
    }
    let cache_root = std::env::var("HOME")
        .map(|home| {
            Path::new(&home)
                .join("Library/Caches")
                .join(&identity.bundle_id)
        })
        .unwrap_or_else(|_| PathBuf::from("/tmp").join(&identity.bundle_id));
    let config = UpdateConfig {
        download_base: "https://getmeridian-app.com/download/macos".to_owned(),
        public_key: meridian_update::RELEASE_PUBLIC_KEY,
        check_interval: std::time::Duration::from_secs(4 * 60 * 60),
        initial_delay: std::time::Duration::from_secs(10),
        cache_root,
    };
    let waker_context = context.clone();
    let updater = Updater::spawn(
        &identity,
        config,
        Arc::new(move || waker_context.request_repaint()),
    );
    (updater, Some(identity))
}

fn save_changed_appearance(shell: &mut Shell, path: &Path) -> std::io::Result<bool> {
    let Some(appearance) = shell.take_appearance() else {
        return Ok(false);
    };
    appearance::save(path, &appearance)?;
    Ok(true)
}

impl MeridianApp {
    /// Applies what arrived since the last frame, within a frame's budget. The
    /// client refills its bounded queue as this drains, so a flood of terminal
    /// output could otherwise keep the loop going and never paint.
    fn drain_updates(&mut self, ctx: &egui::Context) {
        let started = std::time::Instant::now();
        while let Ok(update) = self.client.updates.try_recv() {
            self.shell.apply(update);
            if started.elapsed() >= UPDATE_BUDGET {
                ctx.request_repaint();
                break;
            }
        }
        if let Some(updater) = &self.updater {
            while let Ok(state) = updater.states.try_recv() {
                self.shell.apply_update(state);
            }
        }
    }

    fn flush_commands(&mut self) {
        for command in self.shell.take_commands() {
            self.client.send(command);
        }
        if let Some(updater) = &self.updater {
            for command in self.shell.take_update_commands() {
                updater.send(command);
            }
        }
    }

    fn save_appearance(&mut self) {
        if let Err(error) = save_changed_appearance(&mut self.shell, &self.appearance_file) {
            tracing::warn!(%error, path = %self.appearance_file.display(), "appearance not saved");
            self.shell.apply(ClientUpdate::Error(format!(
                "Couldn’t save appearance settings: {error}"
            )));
        }
    }
}

impl eframe::App for MeridianApp {
    #[cfg(target_os = "macos")]
    fn raw_input_hook(&mut self, _context: &egui::Context, input: &mut egui::RawInput) {
        attachments::translate_clipboard_keys(input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_updates(ui.ctx());
        self.shell.ui(ui);
        self.flush_commands();
        self.save_appearance();
        if self.shell.restart_for_update() {
            // The swap is already done and the relaunch helper is waiting on
            // this process; closing the window is the whole restart.
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn a_settings_change_is_saved_through_the_app_boundary() {
        let shell = Shell::default();
        let mut harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .build_ui_state(|ui, shell| shell.ui(ui), shell);
        harness
            .get_by_role_and_label(Role::Button, "Settings")
            .click();
        harness.run();
        harness.get_by_role_and_label(Role::Button, "Dark").click();
        harness.run();

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("appearance.json");
        assert!(save_changed_appearance(harness.state_mut(), &path).unwrap());
        assert_eq!(
            appearance::load(&path).map(|saved| saved.mode),
            Ok(appearance::Mode::Dark)
        );
        assert!(!save_changed_appearance(harness.state_mut(), &path).unwrap());
    }

    #[test]
    fn a_crash_report_is_surfaced_once_and_never_sent() {
        let folder = tempfile::tempdir().unwrap();
        let appearance = folder.path().join("appearance.json");
        let crashes = folder.path().join("crashes");
        std::fs::create_dir_all(&crashes).unwrap();
        let report = crashes.join("crash-1-1.txt");
        std::fs::write(&report, "local panic details").unwrap();

        let notice = take_crash_notice(&appearance).unwrap();
        assert!(notice.contains("Nothing was sent anywhere"));
        assert!(notice.contains("crash-1-1.seen"));
        assert!(!report.exists());
        assert!(crashes.join("crash-1-1.seen").exists());
        assert_eq!(take_crash_notice(&appearance), None);
    }

    #[test]
    fn native_window_uses_the_embedded_meridian_icon() {
        let icon = super::native_options().viewport.icon.unwrap();
        assert_eq!(
            (icon.width, icon.height),
            (1024, 1024),
            "the 512 pt @2x master"
        );
        assert_eq!(icon.rgba[3], 0, "transparent corner");
        assert_eq!(icon.rgba[(512 * 1024 + 512) * 4 + 3], 255, "opaque tile");
    }
}
