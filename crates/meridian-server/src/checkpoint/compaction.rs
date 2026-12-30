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

pub(super) fn compact(repo: &Path) -> Result<(), String> {
    clear_leftovers(repo)?;
    let base = Base::bare(repo);
    base.git(&["prune", "--expire=now"], false)?;
    base.git(&REPACK, false)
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

fn missing_is_fine(removed: std::io::Result<()>) -> Result<(), String> {
    match removed {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}
