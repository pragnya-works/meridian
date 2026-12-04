//! Native Meridian desktop UI.

pub mod attachments;
pub mod client;
pub mod composer;
mod context_usage;
mod custom_models;
mod effort;
pub mod file_inspector;
mod markdown;
pub mod model;
mod pickers;
pub mod preview;
mod queue_edit;
pub mod shell;
pub mod sidebar;
pub mod theme;
pub mod timeline;
mod user_input;
pub mod widgets;

use client::UiClient;
use shell::Shell;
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

pub fn run(server: ServerConnection) -> eframe::Result<()> {
    // Load the reference vocabulary while the window starts.
    std::thread::spawn(tiktoken_rs::o200k_base_singleton);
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
            let shell = Shell::default()
                .with_local_editor(true)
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
            Ok(Box::new(MeridianApp { client, shell }))
        }),
    )
}

struct MeridianApp {
    client: UiClient,
    shell: Shell,
}

impl MeridianApp {
    fn drain_updates(&mut self) {
        while let Ok(update) = self.client.updates.try_recv() {
            self.shell.apply(update);
        }
    }

    fn flush_commands(&mut self) {
        for command in self.shell.take_commands() {
            self.client.send(command);
        }
    }
}

impl eframe::App for MeridianApp {
    #[cfg(target_os = "macos")]
    fn raw_input_hook(&mut self, _context: &egui::Context, input: &mut egui::RawInput) {
        attachments::translate_clipboard_keys(input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_updates();
        self.shell.ui(ui);
        self.flush_commands();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_window_uses_the_embedded_meridian_icon() {
        let icon = super::native_options().viewport.icon.unwrap();
        assert_eq!((icon.width, icon.height), (512, 512));
        assert_eq!(icon.rgba[3], 0, "transparent corner");
        assert_eq!(icon.rgba[(256 * 512 + 256) * 4 + 3], 255, "opaque tile");
    }
}
