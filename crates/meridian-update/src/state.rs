//! The updater's state as the UI renders it. The worker owns every
//! transition and publishes full snapshots, so the interface never folds
//! events or worries about ordering: whatever arrived last is the truth.

use crate::manifest::Release;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateState {
    /// No bundle identity, a development build, or updates turned off.
    /// Nothing is checked and nothing is shown.
    Disabled,
    /// A check completed and the running build is the newest.
    Current { build: u64 },
    /// A newer, verified release is downloading.
    Downloading { release: Release, received: u64 },
    /// The release is downloaded, signature-verified, extracted and staged
    /// next to the installed app. One restart installs it.
    Ready { release: Release },
    /// A newer release exists but the install location is not writable, so
    /// updating takes a manual download.
    Manual { release: Release },
    /// The swap is done and the app is about to quit for relaunch.
    Restarting,
    /// Something failed. Check failures only surface for manual checks;
    /// periodic failures are logged and leave the previous state alone.
    Failed {
        stage: Stage,
        release: Option<Release>,
        message: String,
    },
}

impl UpdateState {
    pub fn release(&self) -> Option<&Release> {
        match self {
            UpdateState::Downloading { release, .. }
            | UpdateState::Ready { release }
            | UpdateState::Manual { release } => Some(release),
            UpdateState::Failed { release, .. } => release.as_ref(),
            UpdateState::Disabled | UpdateState::Current { .. } | UpdateState::Restarting => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Check,
    Download,
    Verify,
    Extract,
    Install,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Check => "checking for updates",
            Stage::Download => "downloading the update",
            Stage::Verify => "verifying the update",
            Stage::Extract => "preparing the update",
            Stage::Install => "installing the update",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdaterCommand {
    /// Check now instead of waiting for the timer.
    CheckNow,
    /// Swap the staged release into place and restart. Ignored unless the
    /// state is `Ready`.
    Install,
}
