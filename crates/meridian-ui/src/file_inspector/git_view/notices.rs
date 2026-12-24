use super::composer::still_open;
use crate::client::ClientCommand;
use crate::file_inspector::git::{self, Confirm, Git};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, Frame, Label, Layout, Margin, Rect, RichText, Sense, Stroke, Ui, UiBuilder, vec2,
};
use meridian_core::git::{GitAction, GitFailureKind, GitOperation, GitOperationStatus};
use meridian_core::ids::ThreadId;

#[derive(Clone, Copy)]
pub(super) enum Tone {
    Live,
    Success,
    Danger,
}

pub(super) struct NoticeOutput {
    pub(super) dismissed: bool,
    pub(super) clicked: Option<usize>,
}

pub(super) fn notice(
    ui: &mut Ui,
    tone: Tone,
    title: &str,
    detail: &str,
    actions: &[&str],
) -> NoticeOutput {
    let (fill, stroke, icon, color) = match tone {
        Tone::Live => (
            theme::accent_wash(),
            theme::accent().gamma_multiply(0.25),
            None,
            theme::accent(),
        ),
        Tone::Success => (
            theme::raised(),
            theme::border(),
            Some(Icon::Check),
            theme::success(),
        ),
        Tone::Danger => (
            theme::danger_wash(),
            theme::danger().gamma_multiply(0.3),
            Some(Icon::Alert),
            theme::danger(),
        ),
    };
    let mut output = NoticeOutput {
        dismissed: false,
        clicked: None,
    };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(theme::RADIUS)
        .inner_margin(Margin {
            left: 12,
            right: 6,
            top: 8,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (rect, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
                let glyph = Rect::from_center_size(rect.center(), vec2(15.0, 15.0));
                match icon {
                    Some(icon) => widgets::paint_icon(ui, glyph, icon, color),
                    None => {
                        let mut child = ui.new_child(UiBuilder::new().max_rect(glyph));
                        widgets::spinner(&mut child, 14.0, color);
                    }
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let width = ui.available_width() - 30.0;
                    ui.set_max_width(width.max(40.0));
                    ui.add(
                        Label::new(
                            RichText::new(title)
                                .font(theme::medium(13.0))
                                .color(theme::text_strong()),
                        )
                        .wrap(),
                    );
                    if !detail.is_empty() {
                        ui.add(
                            Label::new(
                                RichText::new(detail)
                                    .font(theme::body(12.0))
                                    .color(theme::text_muted()),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    }
                    if !actions.is_empty() {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (index, label) in actions.iter().enumerate() {
                                let kind = if index == 0 {
                                    ButtonKind::Secondary
                                } else {
                                    ButtonKind::Ghost
                                };
                                if widgets::button(ui, kind, None, label).clicked() {
                                    output.clicked = Some(index);
                                }
                            }
                        });
                    }
                });
                if !matches!(tone, Tone::Live) {
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if widgets::icon_button(ui, Icon::Cross, 22.0, "Dismiss").clicked() {
                            output.dismissed = true;
                        }
                    });
                }
            });
        });
    output
}

pub(super) fn operation_notice(
    ui: &mut Ui,
    git: &mut Git,
    operation: &GitOperation,
    thread_id: &ThreadId,
    commands: &mut Vec<ClientCommand>,
) {
    let output = match operation.status {
        GitOperationStatus::Pending | GitOperationStatus::Running => {
            let title = match &operation.action {
                GitAction::Commit { .. } => "Committing…",
                GitAction::Push => "Pushing…",
                GitAction::CreatePullRequest { .. } => "Opening the pull request…",
            };
            let detail = match &operation.action {
                GitAction::Commit { message, .. } => {
                    message.lines().next().unwrap_or_default().to_owned()
                }
                GitAction::Push => "Sending the branch to its remote.".to_owned(),
                GitAction::CreatePullRequest { title, .. } => title.clone(),
            };
            notice(ui, Tone::Live, title, &detail, &[])
        }
        GitOperationStatus::Succeeded => {
            let outcome = operation.outcome.clone().unwrap_or_default();
            let short = outcome
                .commit
                .as_deref()
                .map(|sha| &sha[..sha.len().min(7)])
                .unwrap_or_default()
                .to_owned();
            let (title, detail, actions): (String, String, &[&str]) = match &operation.action {
                GitAction::Commit { message, .. } => (
                    format!("Committed {short}"),
                    message.lines().next().unwrap_or_default().to_owned(),
                    &[],
                ),
                GitAction::Push => (
                    "Pushed".to_owned(),
                    format!(
                        "{} is on {} at {short}.",
                        outcome.branch.as_deref().unwrap_or("The branch"),
                        outcome.remote.as_deref().unwrap_or("the remote")
                    ),
                    &[],
                ),
                GitAction::CreatePullRequest { title, .. } => match &outcome.pull_request {
                    Some(pull_request) => (
                        if still_open(
                            git.status.value.as_ref(),
                            outcome.commit.as_deref(),
                            pull_request,
                        ) {
                            format!("Pull request #{} is open", pull_request.number)
                        } else {
                            format!("Opened pull request #{}", pull_request.number)
                        },
                        title.clone(),
                        &["View pull request"],
                    ),
                    None => ("Pull request opened".to_owned(), title.clone(), &[]),
                },
            };
            let output = notice(ui, Tone::Success, &title, &detail, actions);
            if output.clicked == Some(0)
                && let Some(pull_request) = &outcome.pull_request
            {
                ui.ctx()
                    .open_url(egui::OpenUrl::new_tab(pull_request.url.clone()));
            }
            output
        }
        GitOperationStatus::Failed => {
            let failure = operation.failure.clone().unwrap_or_else(|| {
                meridian_core::git::GitFailure::new(GitFailureKind::Other, "Git failed.")
            });
            let title = failure_title(&operation.action, failure.kind);
            let mut actions: Vec<&str> = Vec::new();
            let confirm = failure.kind == GitFailureKind::ProtectedBranch;
            let edit = matches!(operation.action, GitAction::CreatePullRequest { .. })
                && git::retryable(failure.kind)
                && !git::transient(failure.kind);
            if confirm {
                actions.push("Review and confirm");
            } else if edit {
                actions.push("Edit and try again");
            } else if git::retryable(failure.kind) {
                actions.push("Try again");
            }
            let output = notice(ui, Tone::Danger, title, &failure.message, &actions);
            if output.clicked == Some(0) {
                git.dismissed = Some(operation.id.clone());
                let action = operation.action.clone();
                if edit {
                    git.edit_pull_request(operation);
                } else if confirm {
                    git.confirm = Some(Confirm {
                        action,
                        branch: git
                            .status
                            .value
                            .as_ref()
                            .and_then(|status| status.branch.clone())
                            .unwrap_or_default(),
                    });
                } else {
                    git.start(thread_id, action, operation.allow_default_branch, commands);
                }
            }
            output
        }
    };
    if output.dismissed {
        git.dismissed = Some(operation.id.clone());
    }
}

fn failure_title(action: &GitAction, kind: GitFailureKind) -> &'static str {
    match kind {
        GitFailureKind::Diverged => "The remote branch moved ahead",
        GitFailureKind::AuthRequired => "Sign-in needed",
        GitFailureKind::ProtectedBranch => "Default branch needs confirmation",
        GitFailureKind::NothingToCommit => "Nothing to commit",
        GitFailureKind::BranchMismatch => "Checkout is on another branch",
        GitFailureKind::NoRemote => "No remote",
        GitFailureKind::Network => "Couldn’t reach the remote",
        GitFailureKind::NotPushed => "Branch isn’t pushed",
        GitFailureKind::HostUnsupported => "Host not supported",
        GitFailureKind::HostToolMissing => "GitHub CLI needed",
        GitFailureKind::CommitRejected => "Commit rejected",
        GitFailureKind::IdentityMissing => "Git doesn’t know who you are",
        GitFailureKind::TimedOut => "Git took too long",
        GitFailureKind::NotARepository => "Not a Git repository",
        GitFailureKind::PushRejected => "Push rejected",
        GitFailureKind::Other => match action {
            GitAction::Commit { .. } => "Commit failed",
            GitAction::Push => "Push failed",
            GitAction::CreatePullRequest { .. } => "Couldn’t open the pull request",
        },
    }
}
