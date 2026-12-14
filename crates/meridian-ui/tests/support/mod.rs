//! A project, threads and a connected shell for window tests.

use chrono::{TimeZone, Utc};
use meridian_core::domain::{
    InteractionMode, ModelSelection, Project, RuntimeMode, Thread, ThreadState,
};
use meridian_core::ids::{ProjectId, ThreadId};
use meridian_provider::{ProviderCapabilities, ProviderDescriptor};
use meridian_ui::client::ClientUpdate;
use meridian_ui::shell::Shell;

pub fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
}

pub fn project() -> Project {
    Project {
        id: ProjectId::new(),
        title: "Meridian".to_owned(),
        workspace_root: "/tmp/meridian".to_owned(),
        created_at: now(),
        updated_at: now(),
        archived_at: None,
    }
}

pub fn thread(project_id: &ProjectId, title: &str, provider: &str) -> Thread {
    Thread {
        id: ThreadId::new(),
        project_id: project_id.clone(),
        title: title.to_owned(),
        title_state: Default::default(),
        model_selection: ModelSelection {
            provider_instance_id: provider.to_owned(),
            model: None,
            options: Default::default(),
        },
        runtime_mode: RuntimeMode::Auto,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        created_at: now(),
        updated_at: now(),
        archived_at: None,
        queue_paused: false,
        settled_at: None,
        context_usage: None,
        last_provider_instance_id: None,
        agent_session: None,
    }
}

pub fn provider(instance_id: &str, display_name: &str) -> ProviderDescriptor {
    ProviderDescriptor {
        instance_id: instance_id.to_owned(),
        display_name: display_name.to_owned(),
        driver: format!("{instance_id}-driver"),
        capabilities: ProviderCapabilities {
            model_selection: true,
            reasoning_effort: instance_id == "codex",
            ..ProviderCapabilities::default()
        },
    }
}

pub fn shell_with_thread(thread_title: &str) -> (Shell, Project, Thread) {
    let project = project();
    let thread = thread(&project.id, thread_title, "replay");
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![project.clone()]));
    shell.apply(ClientUpdate::Threads(vec![thread.clone()]));
    shell.apply(ClientUpdate::Providers(vec![
        provider("replay", "Replay (offline)"),
        provider("codex", "Codex"),
    ]));
    shell.model.select_thread(thread.id.clone());
    let state = ThreadState {
        thread: Some(thread.clone()),
        ..ThreadState::default()
    };
    shell.apply(ClientUpdate::ThreadState {
        load_id: 1,
        thread_id: thread.id.clone(),
        state: Box::new(state),
    });
    shell.take_commands();
    (shell, project, thread)
}
