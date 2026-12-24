use crate::manifest::Release;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateState {
    Disabled,
    Current {
        build: u64,
    },
    Downloading {
        release: Release,
        received: u64,
    },
    Ready {
        release: Release,
    },
    Manual {
        release: Release,
    },
    Restarting,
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
    CheckNow,
    Install,
}
