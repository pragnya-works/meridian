use super::{deletion_notice, managed_branch};
use chrono::{DateTime, TimeZone, Utc};
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode, Thread};
use meridian_core::ids::{ProjectId, ThreadId};

fn archived(days_ago: i64, worktree: bool) -> (Thread, DateTime<Utc>) {
    let now = Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap();
    let id = ThreadId::new();
    let thread = Thread {
        branch: worktree.then(|| format!("meridian/{id}")),
        worktree_path: worktree.then(|| "/data/worktrees/thread".to_owned()),
        id,
        project_id: ProjectId::new(),
        title: "Old".to_owned(),
        title_state: Default::default(),
        model_selection: ModelSelection {
            provider_instance_id: "replay".to_owned(),
            model: None,
            options: Default::default(),
        },
        runtime_mode: RuntimeMode::Auto,
        interaction_mode: InteractionMode::Default,
        worktree_isolation: worktree,
        queue_paused: false,
        created_at: now,
        updated_at: now,
        archived_at: Some(now - chrono::TimeDelta::days(days_ago)),
        settled_at: None,
        context_usage: None,
        last_provider_instance_id: None,
        agent_session: None,
        forked_from: None,
        rewind: None,
    };
    (thread, now)
}

#[test]
fn deletion_notice_counts_down_and_mentions_kept_worktrees() {
    let (thread, now) = archived(3, false);
    assert_eq!(
        deletion_notice(&thread, now).as_deref(),
        Some("Deleted automatically in 27 days. Unarchive to keep it.")
    );
    let (thread, now) = archived(29, false);
    assert!(
        deletion_notice(&thread, now)
            .unwrap()
            .contains("within a day")
    );
    let (thread, now) = archived(45, true);
    let notice = deletion_notice(&thread, now).unwrap();
    assert!(
        notice.starts_with("Due for automatic deletion."),
        "{notice}"
    );
    assert!(
        notice.contains("uncommitted changes keeps the thread"),
        "{notice}"
    );

    let (mut thread, now) = archived(1, true);
    assert!(managed_branch(&thread).is_some());
    thread.branch = Some("feature/mine".to_owned());
    assert_eq!(
        managed_branch(&thread),
        None,
        "a user's checkout is not managed"
    );
    thread.archived_at = None;
    assert_eq!(deletion_notice(&thread, now), None);
}
