use super::snapshot::files;
use super::{Stage, run};
use crate::worktree::git;
use meridian_core::ids::ThreadId;
use std::fs;
use std::path::Path;

const NAMES: [&str; 8] = ["a", "b", "d/a", "d/b", "d/e/c", "v", "v/a", "secret.env"];
const INSIDE: [&str; 2] = ["v", "d/e"];
const REPOSITORIES: u64 = 64;
const STEPS: u64 = 24;

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.roll(from.len() as u64) as usize]
    }
}

fn clear(repo: &Path, name: &str) {
    let mut at = repo.to_owned();
    for part in Path::new(name).parent().unwrap().components() {
        at.push(part);
        if fs::symlink_metadata(&at).is_ok_and(|found| !found.is_dir()) {
            fs::remove_file(&at).unwrap();
        }
    }
    fs::create_dir_all(&at).unwrap();
    remove(&repo.join(name));
}

fn remove(path: &Path) {
    match fs::symlink_metadata(path) {
        Ok(found) if found.is_dir() => fs::remove_dir_all(path).unwrap(),
        Ok(_) => fs::remove_file(path).unwrap(),
        Err(_) => {}
    }
}

fn step(repo: &Path, dice: &mut Dice, history: &mut Vec<String>) {
    let name = dice.pick(&NAMES);
    let kind = dice.roll(10);
    history.push(format!("{kind} {name}"));
    let through_link = Path::new(name)
        .ancestors()
        .skip(1)
        .filter(|part| !part.as_os_str().is_empty())
        .any(|part| repo.join(part).is_symlink());
    match kind {
        0..=2 => {
            clear(repo, name);
            fs::write(repo.join(name), format!("{}", dice.roll(1000))).unwrap();
        }
        3 if !through_link => remove(&repo.join(name)),
        #[cfg(unix)]
        4 => {
            clear(repo, name);
            let target = dice.pick(&["a", "d", "nowhere", "../outside"]);
            std::os::unix::fs::symlink(target, repo.join(name)).unwrap();
        }
        #[cfg(unix)]
        5 if !through_link && repo.join(name).is_file() && !repo.join(name).is_symlink() => {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(repo.join(name), mode).unwrap();
        }
        6 => {
            let _ = git(repo, &["add", "--all", "--", name]);
        }
        7 => {
            let _ = git(repo, &["rm", "--cached", "-rfq", "--", name]);
        }
        8 => {
            let _ = git(repo, &["commit", "-qm", "step"]);
        }
        9 => {
            let inner = dice.pick(&INSIDE);
            clear(repo, &format!("{inner}/x"));
            let path = repo.join(inner);
            run(&path, &["init", "-q"]);
            if dice.roll(2) == 0 {
                run(&path, &["config", "user.email", "test@example.com"]);
                run(&path, &["config", "user.name", "Test"]);
                run(&path, &["commit", "-qm", "inside", "--allow-empty"]);
            }
        }
        _ => {}
    }
}

#[test]
fn whatever_state_the_original_is_in_the_fork_gets_exactly_its_files() {
    for seed in 1..=REPOSITORIES {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let stage = Stage::new();
        let mut history = Vec::new();
        for _ in 0..STEPS {
            step(&stage.repo, &mut dice, &mut history);
        }
        let before = files(&stage.repo);
        let fork = ThreadId::new();
        stage
            .pin(&ThreadId::new(), None, &fork)
            .unwrap_or_else(|error| panic!("seed {seed} {history:?}: {error}"));
        assert_eq!(files(&stage.repo), before, "seed {seed} {history:?}");
        let folder = stage
            .start(&fork)
            .unwrap_or_else(|error| panic!("seed {seed} {history:?}: {error}"));
        assert_eq!(files(&folder), before, "seed {seed} {history:?}");
        stage.assert_no_records();
    }
}
