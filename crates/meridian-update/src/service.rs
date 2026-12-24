use crate::identity::Identity;
use crate::install;
use crate::manifest::{self, Release};
use crate::sign;
use crate::state::{Stage, UpdateState, UpdaterCommand};
use sha2::Digest;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc as std_mpsc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc as tokio_mpsc;

pub type Waker = Arc<dyn Fn() + Send + Sync>;

const DMG_NAME: &str = "Meridian-macOS-universal.dmg";
const PROGRESS_STEP: u64 = 1024 * 1024;

#[derive(Clone)]
pub struct UpdateConfig {
    pub download_base: String,
    pub public_key: sign::PublicKey,
    pub check_interval: Duration,
    pub initial_delay: Duration,
    pub cache_root: PathBuf,
}

impl UpdateConfig {
    pub fn manifest_url(&self) -> String {
        format!("{}/latest.json", self.download_base)
    }

    pub fn artifact_url(&self, tag: &str) -> String {
        format!("{}/{tag}/{DMG_NAME}", self.download_base)
    }
}

pub struct Updater {
    commands: tokio_mpsc::UnboundedSender<UpdaterCommand>,
    pub states: std_mpsc::Receiver<UpdateState>,
}

impl Updater {
    pub fn send(&self, command: UpdaterCommand) {
        let _ = self.commands.send(command);
    }

    pub fn spawn(identity: &Identity, config: UpdateConfig, waker: Waker) -> Option<Self> {
        if identity.build == 0 {
            return None;
        }
        let (commands, command_rx) = tokio_mpsc::unbounded_channel();
        let (states_tx, states) = std_mpsc::channel();
        let identity = identity.clone();
        let worker = std::thread::Builder::new()
            .name("meridian-updater".to_owned())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        tracing::warn!(%error, "updater runtime unavailable");
                        return;
                    }
                };
                runtime.block_on(worker(
                    identity,
                    config,
                    command_rx,
                    Notifier {
                        states: states_tx,
                        waker,
                    },
                ));
            });
        if let Err(error) = worker {
            tracing::warn!(%error, "updater thread unavailable");
            return None;
        }
        Some(Self { commands, states })
    }
}

struct Notifier {
    states: std_mpsc::Sender<UpdateState>,
    waker: Waker,
}

impl Notifier {
    fn send(&self, state: UpdateState) {
        if self.states.send(state).is_ok() {
            (self.waker)();
        }
    }
}

struct Active {
    release: Release,
}

async fn worker(
    identity: Identity,
    config: UpdateConfig,
    mut commands: tokio_mpsc::UnboundedReceiver<UpdaterCommand>,
    notifier: Notifier,
) {
    let install_parent = identity
        .bundle
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    install::clean_stale(&config.cache_root, &install_parent);
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(600))
        .user_agent(concat!("meridian-update/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(%error, "updater could not build its HTTP client");
            return;
        }
    };
    let mut active: Option<Active> = None;
    let start = tokio::time::Instant::now() + config.initial_delay;
    let mut ticks = tokio::time::interval_at(start, config.check_interval);
    loop {
        enum Work {
            Tick,
            CheckNow,
            Install,
        }
        let work = tokio::select! {
            _ = ticks.tick() => Work::Tick,
            command = commands.recv() => match command {
                Some(UpdaterCommand::CheckNow) => Work::CheckNow,
                Some(UpdaterCommand::Install) => Work::Install,
                None => break,
            },
        };
        match work {
            Work::Install => install_ready(&identity, &config, &notifier, &mut active),
            Work::Tick => {
                check_once(&identity, &config, &client, &notifier, &mut active, true).await
            }
            Work::CheckNow => {
                check_once(&identity, &config, &client, &notifier, &mut active, false).await
            }
        }
    }
}

async fn check_once(
    identity: &Identity,
    config: &UpdateConfig,
    client: &reqwest::Client,
    notifier: &Notifier,
    active: &mut Option<Active>,
    periodic: bool,
) {
    match fetch_release(config, client).await {
        Ok(None) => {
            tracing::info!("update manifest is unsigned; nothing actionable");
            notifier.send(UpdateState::Current {
                build: identity.build,
            });
        }
        Ok(Some(release)) => {
            if release.build <= identity.build {
                notifier.send(UpdateState::Current {
                    build: identity.build,
                });
                return;
            }
            if active
                .as_ref()
                .is_some_and(|active| active.release.build == release.build)
            {
                return;
            }
            if !install::install_location_writable(&identity.bundle) {
                notifier.send(UpdateState::Manual { release });
                return;
            }
            match download_verify_stage(config, client, identity, &release, notifier).await {
                Ok(()) => {
                    *active = Some(Active {
                        release: release.clone(),
                    });
                    notifier.send(UpdateState::Ready { release });
                }
                Err((stage, message)) => {
                    tracing::warn!(%message, "update preparation failed");
                    notifier.send(UpdateState::Failed {
                        stage,
                        release: Some(release),
                        message,
                    });
                }
            }
        }
        Err(message) => {
            tracing::warn!(%message, "update check failed");
            if !periodic {
                notifier.send(UpdateState::Failed {
                    stage: Stage::Check,
                    release: None,
                    message,
                });
            }
        }
    }
}

async fn fetch_release(
    config: &UpdateConfig,
    client: &reqwest::Client,
) -> Result<Option<Release>, String> {
    let response = client
        .get(config.manifest_url())
        .send()
        .await
        .map_err(|error| format!("the update server could not be reached: {error}"))?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(format!("the update server answered {}", response.status()));
    }
    let body = response
        .bytes()
        .await
        .map_err(|error| format!("the update manifest could not be read: {error}"))?;
    match manifest::validate(&body) {
        Ok(release) => Ok(Some(release)),
        Err(manifest::ManifestRejection::Unsigned) => Ok(None),
        Err(manifest::ManifestRejection::Malformed(reason)) => Err(reason),
    }
}

async fn download_verify_stage(
    config: &UpdateConfig,
    client: &reqwest::Client,
    identity: &Identity,
    release: &Release,
    notifier: &Notifier,
) -> Result<(), (Stage, String)> {
    let scratch = config.cache_root.join(format!("update-{}", release.build));
    let _ = tokio::fs::remove_dir_all(&scratch).await;
    tokio::fs::create_dir_all(&scratch).await.map_err(|error| {
        (
            Stage::Download,
            format!("the update cache is unavailable: {error}"),
        )
    })?;

    let outcome = match download(config, client, release, &scratch, notifier).await {
        Ok(dmg) => {
            let (key, identity, release) = (config.public_key, identity.clone(), release.clone());
            let scratch = scratch.clone();
            tokio::task::spawn_blocking(move || {
                verify_and_stage(&key, &identity, &release, &dmg, &scratch)
            })
            .await
            .unwrap_or_else(|error| {
                Err((
                    Stage::Verify,
                    format!("the download could not be checked: {error}"),
                ))
            })
        }
        Err(failure) => Err(failure),
    };
    if outcome.is_err() {
        let _ = tokio::fs::remove_dir_all(&scratch).await;
    }
    outcome
}

async fn download(
    config: &UpdateConfig,
    client: &reqwest::Client,
    release: &Release,
    scratch: &Path,
    notifier: &Notifier,
) -> Result<PathBuf, (Stage, String)> {
    let response = client
        .get(config.artifact_url(&release.tag))
        .send()
        .await
        .map_err(|error| {
            (
                Stage::Download,
                format!("the download could not start: {error}"),
            )
        })?;
    if response.status() != reqwest::StatusCode::OK {
        return Err((
            Stage::Download,
            format!("the download server answered {}", response.status()),
        ));
    }
    notifier.send(UpdateState::Downloading {
        release: release.clone(),
        received: 0,
    });
    let partial = scratch.join("download.partial");
    let dmg = scratch.join(DMG_NAME);
    let write = async {
        let mut file = tokio::fs::File::create(&partial).await.map_err(|error| {
            (
                Stage::Download,
                format!("the download could not be saved: {error}"),
            )
        })?;
        let mut hasher = sha2::Sha256::new();
        let mut received = 0u64;
        let mut reported = 0u64;
        use futures_util::StreamExt;
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| {
                (
                    Stage::Download,
                    format!("the download broke midway: {error}"),
                )
            })?;
            if received + chunk.len() as u64 > release.bytes {
                return Err((
                    Stage::Download,
                    "the download is larger than the manifest allows".to_owned(),
                ));
            }
            file.write_all(&chunk).await.map_err(|error| {
                (
                    Stage::Download,
                    format!("the download could not be saved: {error}"),
                )
            })?;
            hasher.update(&chunk);
            received += chunk.len() as u64;
            if received - reported >= PROGRESS_STEP {
                reported = received;
                notifier.send(UpdateState::Downloading {
                    release: release.clone(),
                    received,
                });
            }
        }
        file.flush().await.map_err(|error| {
            (
                Stage::Download,
                format!("the download could not be saved: {error}"),
            )
        })?;
        drop(file);
        if received != release.bytes {
            return Err((
                Stage::Download,
                format!(
                    "the download ended at {received} of {} bytes",
                    release.bytes
                ),
            ));
        }
        let digest: [u8; 32] = hasher.finalize().into();
        if digest != release.sha256 {
            return Err((
                Stage::Verify,
                "the download does not match its published checksum".to_owned(),
            ));
        }
        Ok(())
    };
    match write.await {
        Ok(()) => {
            tokio::fs::rename(&partial, &dmg).await.map_err(|error| {
                (
                    Stage::Download,
                    format!("the download could not be finalized: {error}"),
                )
            })?;
            Ok(dmg)
        }
        Err(failure) => {
            let _ = tokio::fs::remove_file(&partial).await;
            Err(failure)
        }
    }
}

fn verify_and_stage(
    public_key: &sign::PublicKey,
    identity: &Identity,
    release: &Release,
    dmg: &Path,
    scratch: &Path,
) -> Result<(), (Stage, String)> {
    let bytes = std::fs::read(dmg).map_err(|error| {
        (
            Stage::Verify,
            format!("the download could not be read back: {error}"),
        )
    })?;
    if !sign::verify(public_key, &release.signature, &bytes) {
        return Err((
            Stage::Verify,
            "the update is not signed by the Meridian release key".to_owned(),
        ));
    }
    drop(bytes);
    let Some(parent) = identity.bundle.parent() else {
        return Err((Stage::Extract, "the install location is unknown".to_owned()));
    };
    let staged = install::staged_path(parent, &uuid::Uuid::new_v4().simple().to_string());
    if staged.exists() {
        let _ = std::fs::remove_dir_all(&staged);
    }
    install::extract_app(dmg, scratch, &staged)
        .map_err(|error| (Stage::Extract, error.to_string()))?;
    if let Err(error) = install::validate_staged(&staged, release.build) {
        let _ = std::fs::remove_dir_all(&staged);
        return Err((Stage::Extract, error.to_string()));
    }
    Ok(())
}

fn install_ready(
    identity: &Identity,
    config: &UpdateConfig,
    notifier: &Notifier,
    active: &mut Option<Active>,
) {
    let Some(active_release) = active.as_ref().map(|active| active.release.clone()) else {
        tracing::warn!("install requested with no release ready");
        return;
    };
    let failure = |message: String| {
        notifier.send(UpdateState::Failed {
            stage: Stage::Install,
            release: Some(active_release.clone()),
            message,
        });
    };
    let Some(parent) = identity.bundle.parent().map(Path::to_path_buf) else {
        failure("the install location is unknown".to_owned());
        return;
    };
    if !install::install_location_writable(&identity.bundle) {
        notifier.send(UpdateState::Manual {
            release: active_release.clone(),
        });
        return;
    }
    let staged = match find_staged(&parent, active_release.build) {
        Some(staged) => staged,
        None => {
            *active = None;
            failure(
                "the prepared update is missing; it downloads again on the next check".to_owned(),
            );
            return;
        }
    };
    if let Err(error) = install::validate_staged(&staged, active_release.build) {
        *active = None;
        let _ = std::fs::remove_dir_all(&staged);
        failure(error.to_string());
        return;
    }
    let backup = install::backup_path(&parent, &uuid::Uuid::new_v4().simple().to_string());
    if let Err(error) = install::swap_in_place(&identity.bundle, &staged, &backup) {
        failure(error.to_string());
        return;
    }
    install::strip_quarantine(&identity.bundle);
    let _ = std::fs::remove_dir_all(&backup);
    let _ = std::fs::remove_dir_all(
        config
            .cache_root
            .join(format!("update-{}", active_release.build)),
    );
    let pid = std::process::id();
    if let Err(error) = install::spawn_relaunch_helper(pid, &identity.bundle) {
        failure(format!(
            "the update is installed but the app could not relaunch itself: {error}. Quit and open Meridian manually."
        ));
        return;
    }
    notifier.send(UpdateState::Restarting);
}

fn find_staged(parent: &Path, build: u64) -> Option<PathBuf> {
    let entries = std::fs::read_dir(parent).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(".meridian-staged-") {
            continue;
        }
        let path = entry.path();
        if crate::identity::read_bundle(&path).is_some_and(|identity| identity.build == build) {
            return Some(path);
        }
    }
    None
}
