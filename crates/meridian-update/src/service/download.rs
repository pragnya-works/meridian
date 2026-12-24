use super::{Notifier, UpdateConfig, verify_and_stage};
use crate::identity::Identity;
use crate::manifest;
use crate::manifest::Release;
use crate::state::{Stage, UpdateState};
use sha2::Digest;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;

pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub(super) const DMG_NAME: &str = "Meridian-macOS-universal.dmg";
const PROGRESS_STEP: u64 = 1024 * 1024;

pub(super) async fn fetch_release(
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

pub(super) async fn download_verify_stage(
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
