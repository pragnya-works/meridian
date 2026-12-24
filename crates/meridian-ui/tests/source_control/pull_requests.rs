use super::fixture::{Desktop, Fixture, fixture, input_value};
use super::git_support::git;
use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use meridian_core::git::{GitFailure, GitOperationStatus, PullRequestRef};
use std::path::PathBuf;

#[test]
fn a_pull_request_that_failed_reopens_with_what_was_sent() {
    let Fixture {
        temp: _temp,
        repo: _repo,
        remote: _remote,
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

    *host.refuse_next.lock().unwrap() = Some(GitFailure::new(
        meridian_core::git::GitFailureKind::Other,
        "Validation failed: a pull request needs a reviewer.",
    ));
    desktop.wait_until("the pull request action", |desktop| {
        desktop.enabled("Pull request")
    });
    desktop.click(Role::Button, "Pull request");
    desktop.wait_until("the drafted pull request", |desktop| {
        desktop.enabled("Create pull request")
    });
    let title = desktop
        .window
        .query_all_by_role(Role::TextInput)
        .find(|node| node.value().as_deref() == Some("Update feature.txt"))
        .unwrap();
    title.focus();
    desktop.window.key_press(egui::Key::End);
    title.type_text(" for review");
    desktop.draw();
    desktop.click(Role::CheckBox, "Open as a draft pull request");
    desktop.click(Role::Button, "Create pull request");
    let refused = desktop.settled("the refused pull request", 2);
    assert_eq!(refused.status, GitOperationStatus::Failed, "{refused:?}");
    desktop.wait_until("the failure card", |desktop| {
        desktop.shows("Couldn’t open the pull request")
            && desktop.shows("a pull request needs a reviewer")
    });
    assert!(
        !desktop.has(Role::Button, "Create pull request"),
        "the dialog stays closed until the user opens it"
    );

    assert!(!desktop.has(Role::Button, "Try again"));
    desktop.click(Role::Button, "Edit and try again");
    desktop.wait_until("the restored pull request", |desktop| {
        desktop.enabled("Create pull request")
    });
    assert_eq!(
        input_value(&desktop, "Update feature.txt").as_deref(),
        Some("Update feature.txt for review")
    );
    assert!(desktop.shows("Kept from the attempt that failed"));
    desktop.click(Role::Button, "Create pull request");
    let opened = desktop.settled("the pull request", 3);
    assert_eq!(opened.status, GitOperationStatus::Succeeded, "{opened:?}");
    assert_eq!(
        host.opened.lock().unwrap().as_slice(),
        [(
            branch,
            "main".to_owned(),
            "Update feature.txt for review".to_owned(),
            "Replay draft covering 1 files.".to_owned(),
            true
        )]
    );

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn new_commits_after_a_pull_request_can_open_another() {
    let Fixture {
        temp: _temp,
        repo: _repo,
        remote: _remote,
        runtime,
        server,
        host,
        mut desktop,
        thread_id: _,
    } = fixture();
    desktop.click(Role::Button, "Changed files");
    desktop.wait_until("the uncommitted count", |desktop| {
        desktop.has(Role::Tab, "Uncommitted, 1 file")
    });
    desktop.click(Role::Tab, "Uncommitted, 1 file");
    desktop.wait_until("the commit message box", |desktop| {
        desktop.has(Role::MultilineTextInput, "Commit message")
    });
    let commit = |desktop: &mut Desktop, message: &str, count: usize| {
        let editor = desktop
            .window
            .get_by_role_and_label(Role::MultilineTextInput, "Commit message");
        editor.click();
        editor.type_text(message);
        desktop.draw();
        desktop.click(Role::Button, "Commit 1 file");
        assert_eq!(
            desktop.settled("the commit", count).status,
            GitOperationStatus::Succeeded
        );
    };
    commit(&mut desktop, "Add the feature", 1);
    desktop.wait_until("the pull request action", |desktop| {
        desktop.enabled("Pull request")
    });
    desktop.click(Role::Button, "Pull request");
    desktop.wait_until("the drafted pull request", |desktop| {
        desktop.enabled("Create pull request")
    });
    desktop.click(Role::Button, "Create pull request");
    assert_eq!(
        desktop.settled("the pull request", 2).status,
        GitOperationStatus::Succeeded
    );
    desktop.wait_until("the pull request link", |desktop| {
        desktop.has(Role::Button, "#42")
    });
    assert!(!desktop.has(Role::Button, "Pull request"));

    host.open.lock().unwrap().clear();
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
    std::fs::write(worktree.join("follow_up.txt"), "more\n").unwrap();
    git(&worktree, &["add", "follow_up.txt"]);
    git(&worktree, &["commit", "-qm", "Follow up"]);
    desktop.click(Role::Button, "Reread the checkout");
    desktop.wait_until("the action without the merged link", |desktop| {
        desktop.enabled("Pull request") && !desktop.has(Role::Button, "#42")
    });
    desktop.wait_until("the past-tense card", |desktop| {
        desktop.shows("Opened pull request #42")
    });
    assert!(!desktop.shows("Pull request #42 is open"));
    desktop.click(Role::Button, "Pull request");
    desktop.wait_until("the drafted pull request", |desktop| {
        desktop.enabled("Create pull request")
    });
    desktop.click(Role::Button, "Create pull request");
    assert_eq!(
        desktop.settled("the second pull request", 3).status,
        GitOperationStatus::Succeeded
    );
    assert_eq!(host.opened.lock().unwrap().len(), 2);
    desktop.wait_until("the new link alone", |desktop| {
        desktop.has(Role::Button, "#43")
            && !desktop.has(Role::Button, "#42")
            && !desktop.has(Role::Button, "Pull request")
    });

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

fn commit_agent_file(desktop: &mut Desktop) {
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
}

#[test]
fn a_pull_request_opened_outside_meridian_is_shown_instead_of_offering_another() {
    let Fixture {
        temp: _temp,
        repo: _repo,
        remote: _remote,
        runtime,
        server,
        host,
        mut desktop,
        thread_id,
    } = fixture();
    host.open.lock().unwrap().push((
        format!("meridian/{thread_id}"),
        PullRequestRef {
            number: 10,
            url: "https://github.com/o/r/pull/10".to_owned(),
        },
    ));
    commit_agent_file(&mut desktop);
    desktop.wait_until("the host's pull request link", |desktop| {
        desktop.has(Role::Button, "#10")
    });
    assert!(
        !desktop.has(Role::Button, "Pull request"),
        "the open pull request takes the branch's new commits"
    );
    assert!(desktop.enabled("Push"), "pushing updates the pull request");
    assert!(host.opened.lock().unwrap().is_empty());

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn an_unreachable_host_still_offers_a_pull_request() {
    let Fixture {
        temp: _temp,
        repo: _repo,
        remote: _remote,
        runtime,
        server,
        host,
        mut desktop,
        thread_id: _,
    } = fixture();
    host.unreachable
        .store(true, std::sync::atomic::Ordering::SeqCst);
    commit_agent_file(&mut desktop);
    desktop.wait_until("the pull request action", |desktop| {
        desktop.enabled("Pull request")
    });

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}
