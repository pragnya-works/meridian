use super::staging::Base;
use std::io::ErrorKind;
use std::path::Path;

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
const LOOSE_OBJECTS: u64 = 1000;

pub(super) fn mark(repo: &Path) {
    let _ = std::fs::write(repo.join(UNFINISHED), "");
}

pub(super) fn is_due(repo: &Path) -> Result<bool, String> {
    if repo.join(UNFINISHED).exists() || repo.join("logs").exists() {
        return Ok(true);
    }
    let counted = Base::bare(repo).git_stdout(&["count-objects", "-v"], false)?;
    let loose = counted
        .lines()
        .find_map(|line| line.strip_prefix("count: ")?.parse::<u64>().ok());
    Ok(loose.is_some_and(|loose| loose >= LOOSE_OBJECTS))
}

pub(super) fn compact(repo: &Path) -> Result<(), String> {
    mark(repo);
    clear_leftovers(repo)?;
    let base = Base::bare(repo);
    base.git(&["prune", "--expire=now"], false)?;
    base.git(&REPACK, false)?;
    missing_is_fine(std::fs::remove_file(repo.join(UNFINISHED)))
}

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
