use super::staging::Base;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Output, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

const REPACK: [&str; 8] = [
    "-c",
    "pack.threads=1",
    "repack",
    "-a",
    "-d",
    "-q",
    "--no-write-bitmap-index",
    "--window-memory=64m",
];

const UNFINISHED: &str = "compaction-due";
const CHECK: Duration = Duration::from_millis(50);

pub(super) fn mark(repo: &Path) {
    let _ = std::fs::write(repo.join(UNFINISHED), "");
}

pub(super) fn is_marked(repo: &Path) -> bool {
    repo.join(UNFINISHED).exists()
}

pub(super) fn is_due(repo: &Path, loose_limit: u64) -> Result<bool, String> {
    if is_marked(repo) || repo.join("logs").exists() {
        return Ok(true);
    }
    let counted = Base::bare(repo).git_stdout(&["count-objects", "-v"], false)?;
    let loose = counted
        .lines()
        .find_map(|line| line.strip_prefix("count: ")?.parse::<u64>().ok());
    Ok(loose.is_some_and(|loose| loose >= loose_limit))
}

pub(super) fn compact(repo: &Path, stopped: &dyn Fn() -> bool) -> Result<(), String> {
    mark(repo);
    clear_leftovers(repo)?;
    let base = Base::bare(repo);
    run_until(&base, &["prune", "--expire=now"], stopped)?;
    run_until(&base, &REPACK, stopped)?;
    missing_is_fine(std::fs::remove_file(repo.join(UNFINISHED)))
}

pub(super) fn run_until(
    base: &Base,
    args: &[&str],
    stopped: &dyn Fn() -> bool,
) -> Result<(), String> {
    if stopped() {
        return Err(format!("git {} was stopped", args.join(" ")));
    }
    let mut command = base.command(args, false);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let child = command
        .spawn()
        .map_err(|error| format!("failed to run git: {error}"))?;
    let group = child.id();
    let (finished, waiting) = mpsc::channel::<std::io::Result<Output>>();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || finished.send(child.wait_with_output()));
        loop {
            match waiting.recv_timeout(CHECK) {
                Err(RecvTimeoutError::Timeout) if stopped() => kill(group),
                Err(RecvTimeoutError::Timeout) => {}
                Ok(output) => return output.map_err(|error| error.to_string()),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("lost track of git".to_owned());
                }
            }
        }
    })?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(unix)]
fn kill(group: u32) {
    // SAFETY: kill(2) reads no memory, and the negative id names the process group spawned above.
    unsafe {
        libc::kill(-(group as libc::pid_t), libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill(_group: u32) {}

fn clear_leftovers(repo: &Path) -> Result<(), String> {
    missing_is_fine(std::fs::remove_dir_all(repo.join("logs")))?;
    missing_is_fine(std::fs::remove_file(repo.join("shallow.lock")))?;
    let Ok(packs) = std::fs::read_dir(repo.join("objects").join("pack")) else {
        return Ok(());
    };
    for pack in packs.flatten() {
        if pack.file_name().to_string_lossy().starts_with(".tmp-") {
            missing_is_fine(std::fs::remove_file(pack.path()))?;
        }
    }
    Ok(())
}

pub(super) fn missing_is_fine(removed: std::io::Result<()>) -> Result<(), String> {
    match removed {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}
