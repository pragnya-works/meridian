use super::composer::still_open;
use meridian_core::git::PullRequestRef;
use meridian_server::git::{GitStatus, HostBranch};

fn pull_request(number: u64) -> PullRequestRef {
    PullRequestRef {
        number,
        url: format!("https://github.com/o/r/pull/{number}"),
    }
}

fn status(head: &str, host_branch: Option<HostBranch>) -> GitStatus {
    GitStatus {
        branch: Some("feature".to_owned()),
        head: Some(head.to_owned()),
        upstream: None,
        ahead: 0,
        behind: 0,
        base: None,
        on_default_branch: false,
        remote: None,
        changed_files: 0,
        conflicted_files: 0,
        in_progress: None,
        hosting: None,
        host_branch,
    }
}

#[test]
fn a_pull_request_reads_as_open_only_while_the_host_says_so() {
    let opened = pull_request(42);
    let open_on_host = |number| {
        Some(HostBranch {
            open_pull_request: Some(pull_request(number)),
        })
    };
    let merged = status("a", Some(HostBranch::default()));
    assert!(!still_open(Some(&merged), Some("a"), &opened));
    let still = status("b", open_on_host(42));
    assert!(still_open(Some(&still), Some("a"), &opened));
    let replaced = status("a", open_on_host(43));
    assert!(!still_open(Some(&replaced), Some("a"), &opened));
    assert!(still_open(Some(&status("a", None)), Some("a"), &opened));
    assert!(!still_open(Some(&status("b", None)), Some("a"), &opened));
    assert!(still_open(None, Some("a"), &opened));
}
