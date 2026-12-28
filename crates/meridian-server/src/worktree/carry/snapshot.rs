use super::{SNAPSHOT, reference};
use crate::worktree::{git, git_reading, git_with};
use meridian_core::ids::ThreadId;
use std::path::Path;

#[derive(PartialEq)]
pub(super) struct Snapshot {
    pub(super) base: String,
    pub(super) commit: String,
}

impl Snapshot {
    pub(super) fn of(store: &Path) -> Option<Self> {
        let saved = std::fs::read_to_string(store.join(SNAPSHOT)).ok()?;
        let (base, commit) = saved.split_once('\n')?;
        Some(Self {
            base: base.to_owned(),
            commit: commit.to_owned(),
        })
    }

    pub(super) fn record(
        repository: &Path,
        tree: &str,
        base: String,
        objects: &Path,
    ) -> Result<Self, String> {
        let names = ["AUTHOR", "COMMITTER"].map(|who| {
            let name = format!("GIT_{who}_NAME");
            let email = format!("GIT_{who}_EMAIL");
            [(name, "Meridian"), (email, "meridian@localhost")]
        });
        let mut envs = names
            .iter()
            .flatten()
            .map(|(key, value)| (key.as_str(), value.as_ref()))
            .collect::<Vec<_>>();
        envs.push(("GIT_OBJECT_DIRECTORY", objects.as_os_str()));
        let message = "Files a branched thread starts from";
        let args = ["commit-tree", tree, "-p", &base, "-m", message];
        let commit = git_with(repository, &args, &envs)?.trim().to_owned();
        let snapshot = Self { base, commit };
        snapshot.keep_borrowed(repository, objects)?;
        Ok(snapshot)
    }

    fn keep_borrowed(&self, repository: &Path, objects: &Path) -> Result<(), String> {
        let kept_apart = [("GIT_OBJECT_DIRECTORY", objects.as_os_str())];
        let before = format!("^{}", self.base);
        let own = ["rev-list", "--objects", "--no-object-names"];
        let own = [&own[..], &[&self.commit, &before]].concat();
        let own = git_with(repository, &own, &kept_apart)?;
        let is_borrowed = |name: &&str| {
            let (folder, file) = name.split_at(2);
            !objects.join(folder).join(file).is_file()
        };
        let borrowed = own.lines().filter(is_borrowed).collect::<Vec<_>>();
        if borrowed.is_empty() {
            return Ok(());
        }
        let packs = objects.join("pack");
        let names = objects.join("borrowed");
        let input = std::fs::create_dir_all(&packs)
            .and_then(|()| std::fs::write(&names, borrowed.join("\n") + "\n"))
            .and_then(|()| std::fs::File::open(&names))
            .map_err(|error| error.to_string())?;
        let pack = packs.join("pack");
        let pack = pack.to_str().ok_or("the worktree root is not UTF-8")?;
        let args = ["pack-objects", "--quiet", pack];
        git_reading(repository, &args, &kept_apart, input.into())?;
        std::fs::remove_file(&names).map_err(|error| error.to_string())
    }

    pub(super) fn publish(
        &self,
        repository: &Path,
        store: &Path,
        thread: &ThreadId,
    ) -> Result<(), String> {
        git(repository, &["update-ref", &reference(thread), &self.base])?;
        let unfinished = store.join(".snapshot");
        std::fs::write(&unfinished, format!("{}\n{}", self.base, self.commit))
            .and_then(|()| std::fs::rename(&unfinished, store.join(SNAPSHOT)))
            .map_err(|error| error.to_string())
    }
}
