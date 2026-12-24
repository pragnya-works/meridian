use std::io::{BufRead, Read};

pub(super) const MAX_PATCH_READ: u64 = 64 * 1024 * 1024;

pub(super) struct Patch {
    pub(super) limit: usize,
    kept: Vec<u8>,
    pub(super) file: Vec<u8>,
    over: bool,
    spare: Vec<u8>,
}

impl Patch {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            kept: Vec::new(),
            file: Vec::new(),
            over: false,
            spare: Vec::new(),
        }
    }

    pub(super) fn read(&mut self, mut source: impl BufRead) -> std::io::Result<u64> {
        let longest = self.limit as u64 + 1;
        let mut line = Vec::new();
        let mut total = 0;
        let mut inside_line = false;
        loop {
            line.clear();
            let read = source.by_ref().take(longest).read_until(b'\n', &mut line)?;
            if read == 0 {
                return Ok(total);
            }
            total += read as u64;
            if !inside_line {
                self.line(&line);
            }
            inside_line = !line.ends_with(b"\n");
        }
    }

    fn line(&mut self, line: &[u8]) {
        if line.starts_with(b"diff --git ") {
            self.end_file();
        }
        self.over |= self.file.len() + line.len() > self.limit;
        if !self.over {
            self.file.extend_from_slice(line);
        }
    }

    fn end_file(&mut self) {
        if !self.over && self.kept.len() + self.file.len() <= self.limit {
            self.kept.append(&mut self.file);
        } else if self.spare.is_empty() {
            self.spare = std::mem::take(&mut self.file);
        }
        self.file.clear();
        self.over = false;
    }

    pub(super) fn finish(mut self) -> String {
        self.end_file();
        let room = (self.limit - self.kept.len()).min(self.spare.len());
        if let Some(end) = self.spare[..room].iter().rposition(|byte| *byte == b'\n') {
            self.kept.extend_from_slice(&self.spare[..=end]);
        }
        String::from_utf8_lossy(&self.kept).into_owned()
    }
}

pub(crate) fn fit_patch(patch: &str, limit: usize) -> String {
    let mut fitted = Patch::new(limit);
    for line in patch.split_inclusive('\n') {
        fitted.line(line.as_bytes());
    }
    fitted.finish()
}
