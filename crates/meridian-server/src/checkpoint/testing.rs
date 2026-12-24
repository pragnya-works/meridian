//! Shared by the snapshot tests.

use std::path::Path;

/// Writes a file under `root`, with its folders.
pub(super) fn write_file(root: &Path, path: &str, contents: impl AsRef<[u8]>) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}
