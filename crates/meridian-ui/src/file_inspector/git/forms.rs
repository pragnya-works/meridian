use super::Git;
use crate::client::{ClientCommand, GitRequest};
use meridian_core::git::{GitAction, GitOperation};
use meridian_core::ids::ThreadId;

#[derive(Default)]
pub(crate) enum Draft {
    #[default]
    Idle,
    Running,
    Failed(String),
}

impl Draft {
    pub(crate) fn running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

#[derive(Default)]
pub(crate) struct PullRequestForm {
    pub title: String,
    pub body: String,
    pub draft: bool,
    pub drafting: Draft,
    pub edited: bool,
    pub focus: bool,
    pub kept: bool,
}

impl PullRequestForm {
    pub(super) fn sent(action: &GitAction) -> Option<Self> {
        let GitAction::CreatePullRequest { title, body, draft } = action else {
            return None;
        };
        Some(Self {
            title: title.clone(),
            body: body.clone(),
            draft: *draft,
            edited: true,
            kept: true,
            ..Self::default()
        })
    }
}

pub(crate) struct Confirm {
    pub action: GitAction,
    pub branch: String,
}

impl Git {
    pub(crate) fn draft_commit(&mut self, thread_id: &ThreadId, commands: &mut Vec<ClientCommand>) {
        self.commit_draft = Draft::Running;
        self.commit_edited = false;
        commands.push(ClientCommand::Git {
            thread_id: thread_id.clone(),
            request: GitRequest::DraftCommit {
                paths: self.commit_paths(),
            },
        });
    }

    pub(crate) fn open_pull_request(
        &mut self,
        thread_id: &ThreadId,
        commands: &mut Vec<ClientCommand>,
    ) {
        if let Some(form) = self.kept_pull_request.take() {
            self.pull_request = Some(PullRequestForm {
                focus: true,
                ..form
            });
            return;
        }
        self.pull_request = Some(PullRequestForm {
            drafting: Draft::Running,
            focus: true,
            ..PullRequestForm::default()
        });
        commands.push(ClientCommand::Git {
            thread_id: thread_id.clone(),
            request: GitRequest::DraftPullRequest,
        });
    }

    pub(crate) fn edit_pull_request(&mut self, operation: &GitOperation) {
        let kept = self
            .kept_pull_request
            .take()
            .or_else(|| PullRequestForm::sent(&operation.action));
        if let Some(form) = kept {
            self.pull_request = Some(PullRequestForm {
                focus: true,
                ..form
            });
        }
    }

    pub(crate) fn redraft_pull_request(
        &mut self,
        thread_id: &ThreadId,
        commands: &mut Vec<ClientCommand>,
    ) {
        if let Some(form) = &mut self.pull_request {
            form.drafting = Draft::Running;
            form.edited = false;
            form.kept = false;
            commands.push(ClientCommand::Git {
                thread_id: thread_id.clone(),
                request: GitRequest::DraftPullRequest,
            });
        }
    }

    pub(crate) fn commit_action(&self) -> GitAction {
        GitAction::Commit {
            message: self.message.trim().to_owned(),
            paths: self.commit_paths(),
        }
    }
}
