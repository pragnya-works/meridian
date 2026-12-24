use super::{
    Folder, FolderListing, MAX_MATCHES, MAX_QUERY_BYTES, MAX_RECENT, edit_distance, folder, list,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

fn repository(path: &Path, branch: &str) {
    fs::create_dir_all(path.join(".git")).unwrap();
    fs::write(
        path.join(".git/HEAD"),
        format!("ref: refs/heads/{branch}\n"),
    )
    .unwrap();
}

fn names(folders: &[Folder]) -> Vec<&str> {
    folders.iter().map(|folder| folder.name.as_str()).collect()
}

#[test]
fn a_prefix_completes_to_sibling_folders_with_their_branches() {
    let home = tempfile::tempdir().unwrap();
    let code = home.path().join("Code");
    repository(&code.join("atlas"), "main");
    repository(&code.join("atlas-marketing"), "dev");
    fs::create_dir_all(code.join("attic-scripts")).unwrap();
    fs::create_dir_all(code.join(".atlas-cache")).unwrap();
    fs::write(code.join("atlas.txt"), "not a folder").unwrap();
    fs::create_dir_all(code.join("beta")).unwrap();

    let FolderListing::Matches { exact, folders } =
        list("~/Code/at", Some(home.path()), &HashSet::new())
    else {
        panic!("expected matches");
    };
    assert_eq!(exact, None);
    assert_eq!(
        names(&folders),
        ["atlas", "atlas-marketing", "attic-scripts"]
    );
    assert_eq!(folders[0].branch.as_deref(), Some("main"));
    assert!(folders[0].repository);
    assert_eq!(folders[1].branch.as_deref(), Some("dev"));
    assert!(!folders[2].repository);
    assert_eq!(folders[2].branch, None);
    assert_eq!(
        Path::new(&folders[0].path),
        code.join("atlas").as_path(),
        "paths are absolute"
    );
}

#[test]
fn a_full_name_is_the_exact_folder_and_siblings_still_complete() {
    let home = tempfile::tempdir().unwrap();
    let code = home.path().join("Code");
    repository(&code.join("atlas"), "main");
    fs::create_dir_all(code.join("atlas-marketing")).unwrap();
    let roots = HashSet::from([code.join("atlas")]);

    let FolderListing::Matches { exact, folders } = list("~/Code/atlas", Some(home.path()), &roots)
    else {
        panic!("expected matches");
    };
    let exact = exact.unwrap();
    assert_eq!(exact.name, "atlas");
    assert!(exact.project, "an open project is marked");
    assert_eq!(names(&folders), ["atlas-marketing"]);
    assert!(!folders[0].project);

    fs::create_dir_all(code.join("atlas/src")).unwrap();
    let FolderListing::Matches { exact, folders } =
        list("~/Code/atlas/", Some(home.path()), &roots)
    else {
        panic!("expected matches");
    };
    assert_eq!(exact.unwrap().name, "atlas");
    assert_eq!(names(&folders), ["src"], "hidden .git stays out");
}

#[test]
fn hidden_folders_complete_only_from_a_dot() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join(".config")).unwrap();
    fs::create_dir_all(home.path().join("code")).unwrap();
    let FolderListing::Matches { folders, .. } = list("~/", Some(home.path()), &HashSet::new())
    else {
        panic!("expected matches");
    };
    assert_eq!(names(&folders), ["code"]);
    let FolderListing::Matches { folders, .. } = list("~/.c", Some(home.path()), &HashSet::new())
    else {
        panic!("expected matches");
    };
    assert_eq!(names(&folders), [".config"]);
}

#[test]
fn matches_are_capped_and_ordered_case_insensitively() {
    let home = tempfile::tempdir().unwrap();
    for index in 0..MAX_MATCHES + 3 {
        fs::create_dir_all(home.path().join(format!("p{index:02}"))).unwrap();
    }
    fs::create_dir_all(home.path().join("P-upper")).unwrap();
    let FolderListing::Matches { folders, .. } = list("p", Some(home.path()), &HashSet::new())
    else {
        panic!("expected matches");
    };
    assert_eq!(folders.len(), MAX_MATCHES);
    assert_eq!(folders[0].name, "P-upper", "case does not split the order");
    assert_eq!(folders[1].name, "p00");
}

#[test]
fn a_typo_suggests_the_nearest_sibling_and_a_file_is_not_a_folder() {
    let home = tempfile::tempdir().unwrap();
    let code = home.path().join("Code");
    repository(&code.join("atlas"), "main");
    fs::write(code.join("notes.md"), "file").unwrap();

    let FolderListing::Missing { nearest } =
        list("~/Code/atlass", Some(home.path()), &HashSet::new())
    else {
        panic!("expected a missing folder");
    };
    assert_eq!(nearest.unwrap().name, "atlas");
    assert_eq!(
        list("~/Code/zzzzzz", Some(home.path()), &HashSet::new()),
        FolderListing::Missing { nearest: None }
    );
    assert_eq!(
        list("~/Code/notes.md", Some(home.path()), &HashSet::new()),
        FolderListing::NotAFolder
    );
    assert_eq!(
        list("~/Nowhere/at", Some(home.path()), &HashSet::new()),
        FolderListing::Missing { nearest: None }
    );
}

#[test]
fn worktree_pointers_and_detached_heads_resolve() {
    let home = tempfile::tempdir().unwrap();
    let main = home.path().join("main");
    repository(&main, "main");
    let linked = home.path().join("linked");
    fs::create_dir_all(main.join(".git/worktrees/linked")).unwrap();
    fs::write(
        main.join(".git/worktrees/linked/HEAD"),
        "ref: refs/heads/feature\n",
    )
    .unwrap();
    fs::create_dir_all(&linked).unwrap();
    fs::write(
        linked.join(".git"),
        "gitdir: ../main/.git/worktrees/linked\n",
    )
    .unwrap();
    let detached = home.path().join("detached");
    repository(&detached, "main");
    fs::write(detached.join(".git/HEAD"), "0123456789abcdef\n").unwrap();

    let roots = HashMap::new();
    let linked = folder(&linked, &roots);
    assert!(linked.repository);
    assert_eq!(linked.branch.as_deref(), Some("feature"));
    let detached = folder(&detached, &roots);
    assert!(detached.repository);
    assert_eq!(detached.branch, None);
    let dangling = home.path().join("dangling");
    fs::create_dir_all(&dangling).unwrap();
    fs::write(dangling.join(".git"), "gitdir: ../missing\n").unwrap();
    assert!(!folder(&dangling, &roots).repository);
}

#[test]
fn recent_repositories_skip_projects_and_put_recent_work_first() {
    let home = tempfile::tempdir().unwrap();
    let code = home.path().join("Code");
    repository(&code.join("meridian"), "main");
    repository(&code.join("old"), "main");
    repository(&code.join("new"), "feat/sync");
    fs::create_dir_all(code.join("plain")).unwrap();
    fs::create_dir_all(code.join(".hidden/.git")).unwrap();
    let past = SystemTime::now() - Duration::from_secs(86_400);
    fs::File::options()
        .write(true)
        .open(code.join("old/.git/HEAD"))
        .unwrap()
        .set_modified(past)
        .unwrap();
    let roots = HashSet::from([code.join("meridian")]);

    let FolderListing::Recent { folders } = list("", Some(home.path()), &roots) else {
        panic!("expected recent folders");
    };
    assert_eq!(names(&folders), ["new", "old"]);
    assert_eq!(folders[0].branch.as_deref(), Some("feat/sync"));
    assert!(folders.iter().all(|folder| !folder.project));
}

#[cfg(unix)]
#[test]
fn every_path_to_a_folder_names_the_same_folder() {
    let home = tempfile::tempdir().unwrap();
    let code = home.path().join("Code");
    repository(&code.join("meridian"), "main");
    repository(&code.join("atlas"), "main");
    std::os::unix::fs::symlink(&code, home.path().join("projects")).unwrap();
    let root = home.path().join("projects/meridian");
    let roots = HashSet::from([root.clone()]);
    let stored = root.to_string_lossy().into_owned();

    let FolderListing::Recent { folders } = list("", Some(home.path()), &roots) else {
        panic!("expected recent folders");
    };
    assert_eq!(names(&folders), ["atlas"], "each folder once, projects out");

    let FolderListing::Matches { exact, folders } =
        list("~/Code/meridian", Some(home.path()), &roots)
    else {
        panic!("expected matches");
    };
    let exact = exact.unwrap();
    assert!(exact.project, "another path to a project is the project");
    assert_eq!(exact.path, stored, "reported where the project stores it");
    assert!(folders.is_empty());

    let FolderListing::Matches { folders, .. } = list("~/Code/", Some(home.path()), &roots) else {
        panic!("expected matches");
    };
    assert_eq!(names(&folders), ["atlas", "meridian"]);
    assert!(!folders[0].project);
    assert!(folders[1].project);
    assert_eq!(folders[1].path, stored);

    if home.path().join("cODE").is_dir() {
        let FolderListing::Matches { exact, .. } =
            list("~/code/MERIDIAN", Some(home.path()), &roots)
        else {
            panic!("expected matches");
        };
        let exact = exact.unwrap();
        assert!(exact.project);
        assert_eq!(exact.path, stored);
    }
}

#[test]
fn recent_work_is_capped() {
    let home = tempfile::tempdir().unwrap();
    for index in 0..MAX_RECENT + 2 {
        repository(&home.path().join(format!("Code/r{index}")), "main");
    }
    let FolderListing::Recent { folders } = list("  ", Some(home.path()), &HashSet::new()) else {
        panic!("expected recent folders");
    };
    assert_eq!(folders.len(), MAX_RECENT);
}

#[test]
fn query_boundaries_and_unresolvable_paths_name_nothing() {
    let home = tempfile::tempdir().unwrap();
    let none = FolderListing::Missing { nearest: None };
    let roots = HashSet::new();
    let at_limit = format!("/{}", "a".repeat(MAX_QUERY_BYTES - 1));
    assert_eq!(list(&at_limit, Some(home.path()), &roots), none);
    let over = format!("/{}", "a".repeat(MAX_QUERY_BYTES));
    assert_eq!(list(&over, Some(home.path()), &roots), none);
    assert_eq!(list("/tmp/\0", Some(home.path()), &roots), none);
    assert_eq!(list("~someone/code", Some(home.path()), &roots), none);
    assert_eq!(list("code", None, &roots), none);

    let folder = home.path().join("x");
    fs::create_dir_all(&folder).unwrap();
    let typed = format!("{}/", folder.display());
    assert!(typed.len() < MAX_QUERY_BYTES);
    assert!(matches!(
        list(&typed, Some(home.path()), &roots),
        FolderListing::Matches { exact: Some(_), .. }
    ));
}

#[cfg(unix)]
#[test]
fn an_unreadable_directory_says_so() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let locked = home.path().join("locked");
    fs::create_dir_all(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let readable = fs::read_dir(&locked).is_ok();
    let listing = list("~/locked/a", Some(home.path()), &HashSet::new());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if !readable {
        assert_eq!(listing, FolderListing::Unreadable);
    }
}

#[test]
fn edit_distance_stops_past_its_limit() {
    let chars = |text: &str| text.chars().collect::<Vec<_>>();
    assert_eq!(edit_distance(&chars("atlass"), &chars("atlas"), 2), Some(1));
    assert_eq!(edit_distance(&chars("atlsa"), &chars("atlas"), 2), Some(2));
    assert_eq!(edit_distance(&chars("zzzzz"), &chars("atlas"), 2), None);
    assert_eq!(edit_distance(&chars("a"), &chars("abcd"), 2), None);
}
