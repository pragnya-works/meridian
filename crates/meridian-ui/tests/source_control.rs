#[path = "source_control/fixture.rs"]
mod fixture;
#[path = "support/git.rs"]
mod git_support;
#[path = "source_control/pull_requests.rs"]
mod pull_requests;
#[path = "support/sidebar.rs"]
mod sidebar;
mod support;

use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use fixture::{Desktop, Fixture, THREAD_TITLE, fixture, fixture_isolated};
use git_support::git;
use meridian_core::git::GitOperationStatus;
use meridian_ui::client::UiClient;
use meridian_ui::shell::Shell;
use std::path::PathBuf;
use std::sync::Arc;

#[test]
fn sidebar_readiness_matches_the_rendered_row_in_both_reply_orders() {
    use meridian_ui::client::ClientUpdate;

    for threads_first in [true, false] {
        let (_, project, thread) = support::shell_with_thread(THREAD_TITLE);
        let mut window = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .build_ui_state(|ui, shell| shell.ui(ui), Shell::default());
        window.state_mut().apply(ClientUpdate::Connected);
        window
            .state_mut()
            .apply(ClientUpdate::Projects(vec![support::project()]));
        let mut replies = [
            ClientUpdate::Threads(vec![thread.clone()]),
            ClientUpdate::Projects(vec![project]),
        ];
        if !threads_first {
            replies.reverse();
        }
        for (index, update) in replies.into_iter().enumerate() {
            window.state_mut().apply(update);
            window.run_steps(3);
            let rendered = window
                .query_by_role_and_label(Role::Button, &thread.title)
                .is_some();
            assert_eq!(rendered, index == 1);
            assert_eq!(
                sidebar::has_thread(&window.state().model, &thread.id),
                rendered
            );
        }
    }
}

#[test]
fn a_worktree_thread_ships_from_review_to_pull_request_in_the_desktop() {
    let Fixture {
        temp: _temp,
        repo,
        remote,
        runtime,
        server,
        host,
        mut desktop,
        thread_id,
    } = fixture();
    let branch = format!("meridian/{thread_id}");

    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the uncommitted count", |desktop| {
        desktop.has(Role::Tab, "Uncommitted, 1 file")
    });
    assert!(desktop.has(Role::Tab, "Turns"));
    assert!(
        desktop.shows(&branch),
        "the header names the thread's branch"
    );
    desktop.click(Role::Tab, "Uncommitted, 1 file");
    desktop.wait_until("the uncommitted file", |desktop| {
        desktop.has(Role::CheckBox, "Include feature.txt")
    });
    assert!(
        !desktop.enabled("Commit 1 file"),
        "a commit needs a message"
    );

    desktop.click(Role::Button, "Draft");
    desktop.wait_until("the drafted message", |desktop| {
        desktop
            .window
            .get_by_role_and_label(Role::MultilineTextInput, "Commit message")
            .value()
            .is_some_and(|value| value.starts_with("Update feature.txt"))
    });
    assert!(desktop.enabled("Commit 1 file"));

    desktop.click(Role::Button, "Commit 1 file");
    let commit = desktop.settled("the commit", 1);
    assert_eq!(commit.status, GitOperationStatus::Succeeded, "{commit:?}");
    let sha = git(&repo, &["rev-parse", &format!("refs/heads/{branch}")]);
    assert_eq!(
        commit.outcome.unwrap().commit.as_deref(),
        Some(sha.as_str())
    );
    assert!(
        git(&repo, &["log", "-1", "--format=%B", &sha]).starts_with("Update feature.txt"),
        "the drafted message is the commit's"
    );
    desktop.wait_until("a clean working tree", |desktop| {
        desktop.shows("Working tree clean") && desktop.has(Role::Tab, "Branch, 1 file")
    });
    assert!(desktop.shows(&format!("Committed {}", &sha[..7])));

    desktop.click(Role::Tab, "Branch, 1 file");
    desktop.wait_until("the branch comparison", |desktop| {
        desktop.shows("1 commit ahead of origin/main")
    });
    desktop.click(Role::Button, "feature.txt");
    desktop.wait_until("the branch diff of the file", |desktop| {
        desktop.shows("Branch · vs origin/main")
    });
    desktop.click(Role::Button, "Back to changed files");

    assert!(desktop.enabled("Push"));
    desktop.click(Role::Button, "Push");
    let push = desktop.settled("the push", 2);
    assert_eq!(push.status, GitOperationStatus::Succeeded, "{push:?}");
    assert_eq!(
        git(&remote, &["rev-parse", &format!("refs/heads/{branch}")]),
        sha
    );
    desktop.wait_until("the synced upstream", |desktop| {
        desktop.shows("Up to date with origin")
    });
    assert!(!desktop.shows(&format!("Up to date with origin/{branch}")));
    assert!(!desktop.enabled("Push"), "nothing is left to push");

    desktop.click(Role::Button, "Pull request");
    desktop.wait_until("the drafted pull request", |desktop| {
        desktop.shows("Open a pull request") && desktop.enabled("Create pull request")
    });
    desktop.click(Role::Button, "Create pull request");
    let opened = desktop.settled("the pull request", 3);
    assert_eq!(opened.status, GitOperationStatus::Succeeded, "{opened:?}");
    assert_eq!(
        host.opened.lock().unwrap().as_slice(),
        [(
            branch.clone(),
            "main".to_owned(),
            "Update feature.txt".to_owned(),
            "Replay draft covering 1 files.".to_owned(),
            false
        )]
    );
    desktop.wait_until("the pull request link", |desktop| {
        desktop.has(Role::Button, "#42") && desktop.shows("Pull request #42 is open")
    });
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn a_rejected_push_stays_on_screen_with_what_to_do_next() {
    let Fixture {
        temp,
        repo,
        remote,
        runtime,
        server,
        mut desktop,
        thread_id,
        ..
    } = fixture();
    let branch = format!("meridian/{thread_id}");
    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the uncommitted count", |desktop| {
        desktop.has(Role::Tab, "Uncommitted, 1 file")
    });
    desktop.click(Role::Tab, "Uncommitted, 1 file");
    desktop.wait_until("the commit message box", |desktop| {
        desktop.has(Role::MultilineTextInput, "Commit message")
    });
    let editor = desktop
        .window
        .get_by_role_and_label(Role::MultilineTextInput, "Commit message");
    editor.click();
    editor.type_text("Add the feature");
    desktop.draw();
    desktop.click(Role::Button, "Commit 1 file");
    assert_eq!(
        desktop.settled("the commit", 1).status,
        GitOperationStatus::Succeeded
    );
    desktop.wait_until("the push button", |desktop| desktop.enabled("Push"));
    desktop.click(Role::Button, "Push");
    assert_eq!(
        desktop.settled("the push", 2).status,
        GitOperationStatus::Succeeded
    );

    let other = temp.path().join("other");
    git(
        temp.path(),
        &[
            "clone",
            "-q",
            "-b",
            &branch,
            remote.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["config", "user.email", "o@example.com"]);
    git(&other, &["config", "user.name", "Other"]);
    std::fs::write(other.join("theirs.txt"), "theirs\n").unwrap();
    git(&other, &["add", "theirs.txt"]);
    git(&other, &["commit", "-qm", "Theirs"]);
    git(&other, &["push", "-q"]);
    let worktree = PathBuf::from(
        desktop
            .window
            .state()
            .model
            .thread
            .as_ref()
            .and_then(|state| state.thread.as_ref()?.worktree_path.clone())
            .unwrap(),
    );
    std::fs::write(worktree.join("mine.txt"), "mine\n").unwrap();
    desktop.click(Role::Button, "Reread the checkout");
    desktop.wait_until("the new file", |desktop| {
        desktop.has(Role::CheckBox, "Include mine.txt")
    });
    let editor = desktop
        .window
        .get_by_role_and_label(Role::MultilineTextInput, "Commit message");
    editor.click();
    editor.type_text("Add mine");
    desktop.draw();
    desktop.click(Role::Button, "Commit 1 file");
    assert_eq!(
        desktop.settled("the second commit", 3).status,
        GitOperationStatus::Succeeded
    );
    desktop.wait_until("one commit to push", |desktop| desktop.enabled("Push 1"));
    desktop.click(Role::Button, "Push 1");
    let rejected = desktop.settled("the rejected push", 4);
    assert_eq!(rejected.status, GitOperationStatus::Failed);
    desktop.wait_until("the failure card", |desktop| {
        desktop.shows("The remote branch moved ahead") && desktop.shows("Pull or rebase")
    });

    let url = format!("http://{}", server.local_addr());
    let mut fresh = Desktop {
        window: egui_kittest::Harness::builder()
            .with_size(egui::vec2(1280.0, 820.0))
            .build_ui_state(|ui, shell| shell.ui(ui), Shell::default()),
        client: UiClient::connect(url, "git-test-token".to_owned(), Arc::new(|| {})),
    };
    fresh.open_thread(&thread_id);
    fresh.wait("the thread state", |model| {
        model
            .thread
            .as_ref()
            .is_some_and(|state| state.git_operations.len() == 4)
    });
    fresh.click(Role::Button, "Changed files");
    fresh.wait_until("the durable failure", |desktop| {
        desktop.shows("The remote branch moved ahead")
    });
    fresh.click(Role::Button, "Dismiss");
    assert!(!fresh.shows("The remote branch moved ahead"));
    assert_eq!(
        git(&remote, &["rev-parse", &format!("refs/heads/{branch}")]),
        git(&other, &["rev-parse", "HEAD"])
    );
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");

    drop(fresh);
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn a_commit_on_the_default_branch_asks_first_in_the_desktop() {
    let Fixture {
        temp: _temp,
        repo,
        remote: _remote,
        runtime,
        server,
        host: _host,
        mut desktop,
        thread_id: _,
    } = fixture_isolated(false);

    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the uncommitted count", |desktop| {
        desktop.has(Role::Tab, "Uncommitted, 1 file")
    });
    desktop.click(Role::Tab, "Uncommitted, 1 file");
    desktop.wait_until("the uncommitted file", |desktop| {
        desktop.has(Role::CheckBox, "Include feature.txt")
    });
    let editor = desktop
        .window
        .get_by_role_and_label(Role::MultilineTextInput, "Commit message");
    editor.click();
    editor.type_text("Add the feature directly");
    desktop.click(Role::Button, "Commit 1 file");
    desktop.wait_until("the confirmation", |desktop| {
        desktop.has(Role::Button, "Commit to main")
    });

    desktop.click(Role::Button, "Cancel");
    desktop.window.run_steps(2);
    assert!(
        desktop
            .window
            .state()
            .model
            .thread
            .as_ref()
            .is_some_and(|state| { state.git_operations.is_empty() }),
        "a cancelled confirmation starts no operation"
    );
    assert!(
        desktop.enabled("Commit 1 file"),
        "the composer stays as it was"
    );

    desktop.click(Role::Button, "Commit 1 file");
    desktop.wait_until("the confirmation again", |desktop| {
        desktop.has(Role::Button, "Commit to main")
    });
    desktop.click(Role::Button, "Commit to main");
    let operation = desktop.settled("the commit", 1);
    assert_eq!(
        operation.status,
        GitOperationStatus::Succeeded,
        "{operation:?}"
    );
    let head = git(&repo, &["rev-parse", "main"]);
    assert_eq!(
        operation.outcome.unwrap().commit.as_deref(),
        Some(head.as_str()),
        "the commit landed on main itself"
    );
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%B", "main"]),
        "Add the feature directly"
    );

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}
