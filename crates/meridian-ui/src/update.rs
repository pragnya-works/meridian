//! What the shell knows about updates. All mechanics — checking, verifying,
//! staging, swapping — live in `meridian-update`; this is presentation only:
//! which release the banner offers, what the settings page says, and the
//! commands the user sends back.

use crate::chrome;
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{Align, Frame, Layout, RichText, Stroke, Ui};
use meridian_update::identity::Identity;
use meridian_update::state::{UpdateState, UpdaterCommand};

pub(crate) struct Updates {
    /// The running app's own version stamping. `None` for development
    /// builds, which never update and never mention updates.
    identity: Option<Identity>,
    state: Option<UpdateState>,
    /// The build whose banner the user closed. A different build reopens it.
    dismissed: Option<u64>,
    /// The user committed to the restart; the swap is underway.
    installing: bool,
    outbox: Vec<UpdaterCommand>,
}

impl Updates {
    pub fn new(identity: Option<Identity>) -> Self {
        Self {
            identity,
            state: None,
            dismissed: None,
            installing: false,
            outbox: vec![],
        }
    }

    pub fn apply(&mut self, state: UpdateState) {
        // A release newer than the one the user dismissed reopens the banner:
        // dismissal is about this build, not about updating in general.
        if let Some(release) = state.release()
            && self.dismissed.is_some_and(|build| release.build != build)
        {
            self.dismissed = None;
        }
        if matches!(state, UpdateState::Restarting) {
            self.installing = false;
        }
        self.state = Some(state);
    }

    pub fn take_commands(&mut self) -> Vec<UpdaterCommand> {
        std::mem::take(&mut self.outbox)
    }

    /// The running build as the settings page presents it.
    pub fn version_label(&self) -> Option<String> {
        let identity = self.identity.as_ref()?;
        Some(format!("{} (build {})", identity.version, identity.build))
    }

    pub fn check_now(&mut self) {
        self.outbox.push(UpdaterCommand::CheckNow);
    }

    pub fn restart_to_update(&mut self) {
        self.installing = true;
        self.dismissed = None;
        self.outbox.push(UpdaterCommand::Install);
    }

    pub fn installing(&self) -> bool {
        self.installing
    }

    /// The swap completed and the relaunch helper is waiting: the app's only
    /// remaining job is to exit.
    pub fn restart_for_update(&self) -> bool {
        matches!(self.state, Some(UpdateState::Restarting))
    }

    /// The banner is only ever about something actionable right now: a
    /// verified release one restart away, or a download link when the install
    /// location is read-only. Checking and downloading stay out of the way.
    pub fn banner(&self) -> Option<Banner> {
        if self.installing {
            return Some(Banner::Installing);
        }
        let release = self.state.as_ref()?.release()?;
        if self.dismissed == Some(release.build) {
            return None;
        }
        match self.state.as_ref()? {
            UpdateState::Ready { .. } => Some(Banner::Ready {
                version: display_version(release),
            }),
            UpdateState::Manual { .. } => Some(Banner::Manual {
                version: display_version(release),
            }),
            _ => None,
        }
    }

    pub fn dismiss_banner(&mut self) {
        if let Some(release) = self.state.as_ref().and_then(UpdateState::release) {
            self.dismissed = Some(release.build);
        }
    }

    /// The settings page status line, e.g. "Meridian is up to date" or
    /// "Downloading the update — 34 MB of 52 MB".
    pub fn status(&self) -> Status {
        match self.state.as_ref() {
            None => Status::Unknown,
            Some(UpdateState::Disabled) => Status::Unknown,
            Some(UpdateState::Current { .. }) => Status::Current,
            Some(UpdateState::Downloading { release, received }) => Status::Downloading {
                received: *received,
                total: release.bytes,
            },
            Some(UpdateState::Ready { release }) => Status::Ready {
                version: display_version(release),
            },
            Some(UpdateState::Manual { release }) => Status::Manual {
                version: display_version(release),
            },
            Some(UpdateState::Restarting) => Status::Restarting,
            Some(UpdateState::Failed { stage, message, .. }) => Status::Failed {
                stage: stage.label(),
                message: message.clone(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Banner {
    Ready { version: Version },
    Manual { version: Version },
    Installing,
}

type Version = String;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Unknown,
    Current,
    Downloading {
        received: u64,
        total: u64,
    },
    Ready {
        version: String,
    },
    Manual {
        version: String,
    },
    Restarting,
    Failed {
        stage: &'static str,
        message: String,
    },
}

/// The version as users know it: the tag without its `v` prefix. During the
/// preview phase the semver is constant and the build is what differs, so
/// the display keeps both — `0.1.0-preview.43`.
fn display_version(release: &meridian_update::manifest::Release) -> String {
    release
        .tag
        .strip_prefix('v')
        .unwrap_or(&release.tag)
        .to_owned()
}

/// Sizes in the UI are short and decimal, matching how the Finder and the
/// download page present them.
pub(crate) fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.0} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.0} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{bytes} B")
    }
}

impl Updates {
    /// The update banner: quiet unless there is something worth one click.
    pub(crate) fn show_banner(&mut self, ui: &mut Ui, lead: f32) {
        let Some(kind) = self.banner() else {
            return;
        };
        let mut action = None;
        Frame::new()
            .fill(theme::accent_wash())
            .stroke(Stroke::new(1.0, theme::accent().gamma_multiply(0.25)))
            .inner_margin(chrome::banner_margin(lead))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    widgets::icon(ui, Icon::Download, widgets::ICON_INLINE, theme::accent());
                    ui.add_space(4.0);
                    let text = match &kind {
                        Banner::Ready { version } => {
                            format!(
                                "Meridian {version} is downloaded and verified — restart to update."
                            )
                        }
                        Banner::Manual { version } => {
                            format!("Meridian {version} is available.")
                        }
                        Banner::Installing => "Finishing the update…".to_owned(),
                    };
                    ui.label(
                        RichText::new(text)
                            .font(theme::body(13.0))
                            .color(theme::text()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if matches!(kind, Banner::Ready { .. } | Banner::Manual { .. })
                            && widgets::button(ui, ButtonKind::Ghost, None, "Dismiss").clicked()
                        {
                            action = Some("dismiss");
                        }
                        match &kind {
                            Banner::Ready { .. } => {
                                if widgets::button(
                                    ui,
                                    ButtonKind::Primary,
                                    None,
                                    "Restart to update",
                                )
                                .clicked()
                                {
                                    action = Some("restart");
                                }
                            }
                            Banner::Manual { .. } => {
                                if widgets::button(ui, ButtonKind::Primary, None, "Download")
                                    .clicked()
                                {
                                    ui.ctx().open_url(egui::OpenUrl::new_tab(
                                        "https://getmeridian-app.com",
                                    ));
                                    action = Some("dismiss");
                                }
                            }
                            Banner::Installing => {}
                        }
                    });
                });
            });
        match action {
            Some("restart") => self.restart_to_update(),
            Some("dismiss") => self.dismiss_banner(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_update::manifest::Release;

    fn release(build: u64) -> Release {
        Release {
            tag: format!("v0.1.0-preview.{build}"),
            version: format!("0.1.0-preview.{build}"),
            build,
            sha256: [0; 32],
            bytes: 52_000_000,
            signature: [0; 64],
        }
    }

    fn updates() -> Updates {
        Updates::new(Some(Identity {
            bundle: "/Applications/Meridian.app".into(),
            bundle_id: "io.github.shubho0908.meridian".into(),
            build: 41,
            version: "0.1.0".into(),
        }))
    }

    #[test]
    fn a_ready_release_offers_a_banner_until_dismissed() {
        let mut updates = updates();
        assert_eq!(updates.banner(), None);
        updates.apply(UpdateState::Ready {
            release: release(42),
        });
        assert!(matches!(updates.banner(), Some(Banner::Ready { .. })));
        updates.dismiss_banner();
        assert_eq!(updates.banner(), None);
        // The same build staying ready keeps the banner closed…
        updates.apply(UpdateState::Ready {
            release: release(42),
        });
        assert_eq!(updates.banner(), None);
        // …but a newer build is a new question.
        updates.apply(UpdateState::Ready {
            release: release(43),
        });
        assert!(matches!(updates.banner(), Some(Banner::Ready { .. })));
    }

    #[test]
    fn restart_flows_to_the_worker_and_clears_dismissal() {
        let mut updates = updates();
        updates.apply(UpdateState::Ready {
            release: release(42),
        });
        updates.dismiss_banner();
        assert_eq!(updates.banner(), None);
        updates.restart_to_update();
        assert_eq!(updates.take_commands(), vec![UpdaterCommand::Install]);
        assert_eq!(updates.banner(), Some(Banner::Installing));
        assert!(updates.installing());
        updates.apply(UpdateState::Restarting);
        assert!(!updates.installing());
    }

    #[test]
    fn download_progress_reads_off_the_state() {
        let mut updates = updates();
        updates.apply(UpdateState::Downloading {
            release: release(42),
            received: 26_000_000,
        });
        assert_eq!(
            updates.status(),
            Status::Downloading {
                received: 26_000_000,
                total: 52_000_000
            }
        );
        // A download in flight is not banner-worthy yet.
        assert_eq!(updates.banner(), None);
    }

    #[test]
    fn byte_formatting_matches_finder_style() {
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1_500), "2 KB");
        assert_eq!(format_bytes(52_000_000), "52 MB");
    }
}
