//! Native Meridian desktop UI.

pub mod client;
pub mod composer;
pub mod model;
pub mod shell;
pub mod sidebar;
pub mod theme;
pub mod timeline;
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

pub fn run(server: ServerConnection) -> eframe::Result<()> {
    let macos = cfg!(target_os = "macos");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Meridian")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([860.0, 560.0])
            .with_fullsize_content_view(macos)
            .with_titlebar_shown(!macos)
            .with_title_shown(!macos),
        ..Default::default()
    };
    eframe::run_native(
        "Meridian",
        options,
        Box::new(move |creation| {
            let context = creation.egui_ctx.clone();
            let client = UiClient::connect(
                server.url,
                server.auth_token,
                Arc::new(move || context.request_repaint()),
            );
            let shell = Shell::default()
                .with_top_inset(if macos { 28.0 } else { 0.0 })
                .with_folder_picker(Box::new(|| {
                    rfd::FileDialog::new()
                        .set_title("Add project folder")
                        .pick_folder()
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
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_updates();
        self.shell.ui(context);
        self.flush_commands();
    }
}
