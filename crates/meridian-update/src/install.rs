//! The macOS install mechanics: extracting a verified DMG, staging the new
//! bundle next to the installed one, and swapping them atomically in place.
//!
//! The swap uses `renamex_np(RENAME_SWAP)`, which exchanges the two paths in
//! one atomic filesystem operation: at no instant is the application missing
//! or half-copied. After the swap the staging path holds the old bundle, so
//! it doubles as the backup until cleanup. Filesystems without swap support
//! fall back to a rename pair with rollback.

use crate::identity;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("the install location is not writable")]
    NotWritable,
    #[error("the disk image could not be mounted: {0}")]
    Attach(String),
    #[error("the disk image does not contain Meridian.app")]
    MissingApp,
    #[error("the app could not be copied out of the disk image: {0}")]
    Copy(String),
    #[error("the staged app is not a valid Meridian build {0}: {1}")]
    InvalidStaged(u64, String),
    #[error("the staged app's code signature does not verify")]
    SignatureInvalid,
    #[error("the update could not be put in place: {0}")]
    Swap(String),
    #[error("the relaunch helper could not be started: {0}")]
    Helper(String),
}

/// The hidden sibling path a bundle is staged at, next to the install so
/// the final swap is always on one volume.
pub fn staged_path(install_parent: &Path, nonce: &str) -> PathBuf {
    install_parent.join(format!(".meridian-staged-{nonce}"))
}

pub fn backup_path(install_parent: &Path, nonce: &str) -> PathBuf {
    install_parent.join(format!(".meridian-backup-{nonce}"))
}

/// Creates and deletes a probe file in the install's parent directory.
/// This is the real question — rename rights come from the directory, not
/// the bundle — and it answers translocated and read-only homes too.
pub fn install_location_writable(bundle: &Path) -> bool {
    let Some(parent) = bundle.parent() else {
        return false;
    };
    let probe = parent.join(format!(".meridian-probe-{}", uuid::Uuid::new_v4().simple()));
    match std::fs::File::create(&probe) {
        Ok(file) => {
            drop(file);
            std::fs::remove_file(&probe).is_ok()
        }
        Err(_) => false,
    }
}

fn run(command: &mut Command) -> Result<std::process::Output, String> {
    let output = command.output().map_err(|error| {
        format!(
            "{} could not start: {error}",
            command.get_program().to_string_lossy()
        )
    })?;
    Ok(output)
}

fn bash_escape(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

struct Mount {
    point: PathBuf,
}

impl Mount {
    /// Attaches the image read-only at a private mount point. The bytes are
    /// already authenticated, so the image's own checksum pass is skipped.
    fn attach(dmg: &Path, point: &Path) -> Result<Mount, InstallError> {
        std::fs::create_dir_all(point).map_err(|error| InstallError::Attach(error.to_string()))?;
        let output = run(Command::new("hdiutil")
            .arg("attach")
            .arg("-readonly")
            .arg("-nobrowse")
            .arg("-noverify")
            .arg("-plist")
            .arg("-mountpoint")
            .arg(point)
            .arg(dmg))
        .map_err(InstallError::Attach)?;
        if !output.status.success() {
            return Err(InstallError::Attach(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ));
        }
        Ok(Mount {
            point: point.to_path_buf(),
        })
    }

    fn detach(self) {
        let detached = run(Command::new("hdiutil")
            .arg("detach")
            .arg("-quiet")
            .arg(&self.point));
        if detached.is_err()
            || !detached
                .as_ref()
                .is_ok_and(|output| output.status.success())
        {
            let _ = run(Command::new("hdiutil")
                .arg("detach")
                .arg("-force")
                .arg("-quiet")
                .arg(&self.point));
        }
    }
}

/// Copies `Meridian.app` out of a verified disk image into `destination`,
/// which must not exist yet. `ditto` preserves the bundle exactly, the way
/// the Finder and the DMG smoke test do.
pub fn extract_app(dmg: &Path, scratch: &Path, destination: &Path) -> Result<(), InstallError> {
    let mount = Mount::attach(dmg, &scratch.join("volume"))?;
    let source = mount.point.join("Meridian.app");
    let copied = if source.is_dir() {
        let output =
            run(Command::new("ditto").arg(&source).arg(destination)).map_err(InstallError::Copy)?;
        if output.status.success() {
            Ok(())
        } else {
            Err(InstallError::Copy(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ))
        }
    } else {
        Err(InstallError::MissingApp)
    };
    mount.detach();
    copied
}

/// The staged copy must be the release it claims to be: a Meridian bundle
/// whose own build number matches the manifest, with a code signature that
/// still verifies after the copy. Anything less is never swapped in.
pub fn validate_staged(staged: &Path, expected_build: u64) -> Result<(), InstallError> {
    let reject = |reason: &str| InstallError::InvalidStaged(expected_build, reason.to_owned());
    let identity =
        identity::read_bundle(staged).ok_or_else(|| reject("it is not a Meridian bundle"))?;
    if identity.build != expected_build {
        return Err(reject(&format!(
            "it is build {} not {expected_build}",
            identity.build
        )));
    }
    let plist = plist::Value::from_file(staged.join("Contents/Info.plist"))
        .map_err(|_| reject("its Info.plist does not parse"))?;
    let executable = plist
        .as_dictionary()
        .and_then(|table| table.get("CFBundleExecutable"))
        .and_then(plist::Value::as_string)
        .ok_or_else(|| reject("it has no CFBundleExecutable"))?;
    if !staged.join("Contents/MacOS").join(executable).is_file() {
        return Err(reject("its executable is missing"));
    }
    let output = run(Command::new("codesign")
        .arg("--verify")
        .arg("--strict")
        .arg(staged))
    .map_err(InstallError::Copy)?;
    if !output.status.success() {
        return Err(InstallError::SignatureInvalid);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn rename_swap(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "path contains NUL"))?;
    // SAFETY: both arguments are valid NUL-terminated paths for the duration
    // of the call, and the flag requests the atomic exchange.
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Exchanges the live bundle and the staged one. Returns the path the old
/// bundle now occupies — the backup — for the caller to clean up.
pub fn swap_in_place(target: &Path, staged: &Path, backup: &Path) -> Result<(), InstallError> {
    #[cfg(target_os = "macos")]
    {
        match rename_swap(staged, target) {
            Ok(()) => {
                // The staged path now holds the previous bundle. Move it aside
                // so callers have one conventional backup path to remove.
                if std::fs::rename(staged, backup).is_err() {
                    // Removal in place is just as good; the backup is only cleanup.
                    let _ = std::fs::remove_dir_all(staged);
                }
                return Ok(());
            }
            Err(error)
                if error.raw_os_error() == Some(libc::ENOSYS)
                    || error.raw_os_error() == Some(libc::ENOTSUP) =>
            {
                tracing::warn!(%error, "atomic rename swap unsupported; using rename pair");
            }
            Err(error) => {
                return Err(InstallError::Swap(error.to_string()));
            }
        }
    }
    // Fallback: rename pair with rollback. The vulnerable window is two
    // adjacent syscalls; the atomic path above covers APFS, which is to say
    // practically every install.
    if let Err(error) = std::fs::rename(target, backup) {
        return Err(InstallError::Swap(format!(
            "the installed app could not be moved aside: {error}"
        )));
    }
    if let Err(error) = std::fs::rename(staged, target) {
        let undo = std::fs::rename(backup, target);
        return Err(InstallError::Swap(match undo {
            Ok(()) => format!(
                "the update could not be moved into place: {error}; the previous install was restored"
            ),
            Err(undo_error) => format!(
                "the update could not be moved into place: {error}; restoring the previous install failed too ({undo_error}); it is still at {}",
                backup.display()
            ),
        }));
    }
    Ok(())
}

/// Best-effort removal of the quarantine attribute. Nothing copied by the
/// updater carries it, but stripping whatever a future pipeline adds keeps
/// the relaunched app out of Gatekeeper's first-run path entirely.
pub fn strip_quarantine(path: &Path) {
    let _ = run(Command::new("xattr")
        .arg("-rd")
        .arg("com.apple.quarantine")
        .arg(path));
}

/// Starts the detached relaunch helper: a tiny shell loop that waits for
/// this process to exit — bounded, so a failed quit never leaves it
/// lurking — and then opens the updated app. Everything risky already
/// happened in Rust; the helper cannot break the install, only relaunch it.
pub fn spawn_relaunch_helper(pid: u32, app: &Path) -> Result<(), InstallError> {
    let script = format!(
        "elapsed=0; while kill -0 {pid} 2>/dev/null; do elapsed=$((elapsed + 1)); \
         if [ $elapsed -gt 300 ]; then exit 0; fi; sleep 0.2; done; open -n -- {}",
        bash_escape(app)
    );
    let child = Command::new("/bin/sh")
        .arg("-c")
        // rust-doctor: allow(rust_doctor::source::dynamic_shell_command) -- pid is an inert u32 and the path is POSIX shell-escaped; shell_escaping_survives_hostile_paths tests the boundary.
        .arg(script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| InstallError::Helper(error.to_string()))?;
    // Never waited on: it outlives this process by design and launchd reaps it.
    drop(child);
    Ok(())
}

/// Removes update leftovers older than an hour: abandoned staging and
/// backup directories beside the install, and expired download scratch in
/// the cache. The age floor keeps a concurrent second instance's in-flight
/// work out of the sweep.
pub fn clean_stale(cache_root: &Path, install_parent: &Path) {
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let aged_out = |entry: &std::fs::DirEntry| {
        entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| modified < cutoff)
    };
    for (directory, prefix) in [
        (install_parent, ".meridian-staged-"),
        (install_parent, ".meridian-backup-"),
        (cache_root, "update-"),
    ] {
        let Ok(entries) = directory.read_dir() else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(prefix) && aged_out(&entry) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_escaping_survives_hostile_paths() {
        for path in [
            "/Applications/Meridian.app",
            "/Applications/Meridian's app.app",
            "/tmp/weird 'quoted' $HOME `rm`.app",
        ] {
            let escaped = bash_escape(Path::new(path));
            let output = Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("printf %s {escaped}"))
                .output()
                .unwrap();
            assert!(output.status.success());
            assert_eq!(String::from_utf8(output.stdout).unwrap(), path);
        }
    }

    #[test]
    fn probe_answers_the_real_question() {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("Meridian.app");
        std::fs::create_dir_all(&bundle).unwrap();
        assert!(install_location_writable(&bundle));
        assert!(!install_location_writable(Path::new(
            "/System/Library/CoreServices/Fake.app"
        )));
    }

    #[test]
    fn cleanup_only_touches_aged_update_leftovers() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("cache");
        let parent = directory.path().join("Applications");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&parent).unwrap();
        for (root, name) in [
            (&parent, ".meridian-staged-old"),
            (&parent, ".meridian-backup-old"),
            (&cache, "update-old"),
        ] {
            let path = root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            let hour_ago = filetime::FileTime::from_unix_time(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64
                    - 3700,
                0,
            );
            filetime::set_file_times(&path, hour_ago, hour_ago).unwrap();
        }
        let fresh = parent.join(".meridian-staged-fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        let unrelated = parent.join("Meridian.app");
        std::fs::create_dir_all(&unrelated).unwrap();

        clean_stale(&cache, &parent);

        assert!(!parent.join(".meridian-staged-old").exists());
        assert!(!parent.join(".meridian-backup-old").exists());
        assert!(!cache.join("update-old").exists());
        assert!(fresh.exists(), "in-flight work survives the sweep");
        assert!(unrelated.exists());
    }
}
