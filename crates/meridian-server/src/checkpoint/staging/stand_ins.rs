use super::Base;
use super::paths::is_executable;

pub(crate) fn stand_in_text(reason: &str, size: u64, modified: Option<u128>) -> String {
    let mut text =
        format!("{reason}: recorded by size and time, not content.\nSize: {size} bytes\n");
    if let Some(modified) = modified {
        text.push_str(&format!("Modified: {modified}\n"));
    }
    text
}

pub(crate) fn is_stand_in(content: &[u8]) -> bool {
    const LONGEST: usize = 256;
    let Some(text) = (content.len() <= LONGEST)
        .then(|| std::str::from_utf8(content).ok())
        .flatten()
    else {
        return false;
    };
    let mut lines = text.lines();
    lines
        .next()
        .is_some_and(|line| line.ends_with(": recorded by size and time, not content."))
        && lines
            .next()
            .is_some_and(|line| line.starts_with("Size: ") && line.ends_with(" bytes"))
        && lines
            .next()
            .is_none_or(|line| line.starts_with("Modified: "))
        && lines.next().is_none()
}

pub(super) struct StandIn {
    pub(super) path: Vec<u8>,
    pub(super) metadata: std::fs::Metadata,
    pub(super) reason: String,
}

impl Base {
    pub(super) fn add_stand_ins(&self, files: &[StandIn]) -> Result<(), String> {
        if files.is_empty() {
            return Ok(());
        }
        let mut entries = Vec::new();
        for file in files {
            let modified = file
                .metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |time| time.as_nanos());
            let text = stand_in_text(&file.reason, file.metadata.len(), Some(modified));
            let blob = self.git_bytes(
                &["hash-object", "-w", "--stdin"],
                Some(text.as_bytes()),
                false,
            )?;
            let mode = if is_executable(&file.metadata) {
                "100755"
            } else {
                "100644"
            };
            let blob = String::from_utf8_lossy(&blob);
            entries.extend_from_slice(format!("{mode} {}\t", blob.trim()).as_bytes());
            entries.extend_from_slice(&file.path);
            entries.push(0);
        }
        self.git_bytes(
            &["update-index", "-z", "--index-info"],
            Some(&entries),
            true,
        )
        .map(drop)
    }
}
