use super::composer::Dock;
use super::file_list::plural;
use crate::client::ClientCommand;
use crate::file_inspector::git::{self, Git, Source};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{Align, Color32, Label, Layout, RichText, Sense, Ui, UiBuilder, vec2};
use meridian_core::git::GitAction;
use meridian_server::git::GitStatus;

const SYNC_LINE_MIN: f32 = 160.0;

pub(super) fn actions(
    ui: &mut Ui,
    git: &mut Git,
    status: &GitStatus,
    dock: &Dock<'_>,
    busy: bool,
    uncommitted: bool,
    commands: &mut Vec<ClientCommand>,
) {
    let host_branch = status.host_branch.as_ref();
    let recorded = git::recorded_pull_request(dock.state).filter(|_| host_branch.is_none());
    let pull_request = host_branch.map_or_else(
        || recorded.map(|(pull_request, _)| pull_request.clone()),
        |host| host.open_pull_request.clone(),
    );
    let hosting = status.hosting.as_ref();
    let can_open = hosting.is_some_and(|host| host.capabilities.pull_requests);
    let ahead_of_base = status.base.as_ref().is_some_and(|base| base.ahead > 0);
    let unpushed = status.branch.is_some()
        && status.head.is_some()
        && (status.upstream.is_none() || status.ahead > 0);
    let composing = git.source == Source::Uncommitted && uncommitted;
    let commits_since_pull_request =
        recorded.is_some_and(|(_, commit)| commit.is_none() || commit != status.head.as_deref());
    let offers_pull_request = (pull_request.is_none()
        || (commits_since_pull_request && ahead_of_base))
        && hosting.is_some()
        && !status.on_default_branch
        && status.branch.is_some();
    let pull_request_primary =
        !composing && offers_pull_request && ahead_of_base && pull_request.is_none();
    let push_worthwhile = status.ahead > 0 || (status.upstream.is_none() && ahead_of_base);
    let push_primary = !composing && unpushed && push_worthwhile && !pull_request_primary;
    let mut actions_width = 0.0;
    let mut actions = 0;
    if let Some(pull_request) = &pull_request {
        actions_width += widgets::button_width(ui, None, &format!("#{}", pull_request.number));
        actions += 1;
    }
    if offers_pull_request {
        actions_width += widgets::button_width(ui, None, "Pull request");
        actions += 1;
    }
    if status.remote.is_some() && status.branch.is_some() {
        let label = if status.ahead > 0 && status.upstream.is_some() {
            format!("Push {}", status.ahead)
        } else {
            "Push".to_owned()
        };
        actions_width += widgets::button_width(ui, None, &label);
        actions += 1;
    }
    if actions > 0 {
        actions_width += 8.0 * actions as f32;
    }
    let (icon, line, color) = sync_line(status);
    let sync = |ui: &mut Ui, width: f32| {
        widgets::icon(ui, icon, widgets::ICON_INLINE, color);
        let (line_rect, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
        let mut line_ui = ui.new_child(UiBuilder::new().max_rect(line_rect));
        line_ui.add(
            Label::new(
                RichText::new(line.clone())
                    .font(theme::body(12.0))
                    .color(theme::text_muted()),
            )
            .truncate(),
        );
    };
    let inline = widgets::ICON_INLINE + 8.0;
    let stacked = ui.available_width() - actions_width - inline - 6.0 < SYNC_LINE_MIN;
    if stacked {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            sync(ui, (ui.available_width() - inline).max(0.0));
        });
        ui.add_space(4.0);
    }
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.spacing_mut().item_spacing.x = 8.0;
        if !stacked {
            sync(ui, ui.available_width() - actions_width - inline - 6.0);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(pull_request) = &pull_request {
                let label = format!("#{}", pull_request.number);
                let response =
                    widgets::button(ui, ButtonKind::Secondary, None, &label).on_hover_text(
                        format!("Open pull request {} in the browser", pull_request.url),
                    );
                if response.clicked() {
                    ui.ctx()
                        .open_url(egui::OpenUrl::new_tab(pull_request.url.clone()));
                }
            }
            if offers_pull_request {
                let primary = pull_request_primary;
                let kind = if primary {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Secondary
                };
                let reason = if !can_open {
                    hosting
                        .and_then(|host| host.setup_hint.as_deref())
                        .or(Some("Pull requests aren’t available for this remote."))
                } else if !ahead_of_base {
                    Some("Commit first: the branch has nothing its base doesn’t.")
                } else {
                    None
                };
                let response = ui
                    .add_enabled_ui(!busy && reason.is_none(), |ui| {
                        widgets::button(ui, kind, None, "Pull request")
                    })
                    .inner;
                let host = hosting.map_or("the host", |host| host.name.as_str());
                let response = match (reason, &pull_request) {
                    (Some(reason), _) => response.on_disabled_hover_text(reason),
                    (None, Some(recorded)) => response.on_hover_text(format!(
                        "Open a pull request on {host} for the newer commits. If #{} is still \
                         open, it’s used instead.",
                        recorded.number
                    )),
                    (None, None) => {
                        response.on_hover_text(format!("Open a pull request on {host}"))
                    }
                };
                if response.clicked() {
                    git.open_pull_request(dock.thread_id, commands);
                }
            }
            if status.remote.is_some() && status.branch.is_some() {
                let kind = if push_primary {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Secondary
                };
                let label = if status.ahead > 0 && status.upstream.is_some() {
                    format!("Push {}", status.ahead)
                } else {
                    "Push".to_owned()
                };
                let reason = (!unpushed).then_some("Nothing to push: the remote has every commit.");
                let response = ui
                    .add_enabled_ui(!busy && unpushed, |ui| {
                        widgets::button(ui, kind, None, &label)
                    })
                    .inner;
                let response = match reason {
                    Some(reason) => response.on_disabled_hover_text(reason),
                    None => response.on_hover_text(match &status.remote {
                        Some(remote) => format!("Push to {}", remote.name),
                        None => "Push".to_owned(),
                    }),
                };
                if response.clicked() {
                    git.start(dock.thread_id, GitAction::Push, false, commands);
                }
            }
        });
    });
}

fn sync_line(status: &GitStatus) -> (Icon, String, Color32) {
    if let Some(operation) = &status.in_progress {
        return (
            Icon::Alert,
            format!("A {operation} is in progress. Finish it in a terminal."),
            theme::warning(),
        );
    }
    if status.conflicted_files > 0 {
        return (
            Icon::Alert,
            format!("{} with conflicts", plural(status.conflicted_files, "file")),
            theme::warning(),
        );
    }
    if status.branch.is_none() {
        return (Icon::Alert, "HEAD is detached".to_owned(), theme::warning());
    }
    if status.remote.is_none() {
        return (
            Icon::Branch,
            "No remote to push to".to_owned(),
            theme::text_faint(),
        );
    }
    let upstream =
        status
            .upstream
            .as_deref()
            .map(|upstream| match (&status.remote, &status.branch) {
                (Some(remote), Some(branch)) if upstream == format!("{}/{branch}", remote.name) => {
                    remote.name.as_str()
                }
                _ => upstream,
            });
    match upstream {
        None => (
            Icon::Branch,
            "Not on the remote yet".to_owned(),
            theme::text_faint(),
        ),
        Some(upstream) => match (status.ahead, status.behind) {
            (0, 0) => (
                Icon::Check,
                format!("Up to date with {upstream}"),
                theme::success(),
            ),
            (ahead, 0) => (
                Icon::ArrowUp,
                format!("{} to push", plural(ahead, "commit")),
                theme::text_faint(),
            ),
            (0, behind) => (
                Icon::Download,
                format!("{behind} behind {upstream}"),
                theme::warning(),
            ),
            (ahead, behind) => (
                Icon::Alert,
                format!("Diverged: {ahead} ahead, {behind} behind {upstream}"),
                theme::warning(),
            ),
        },
    }
}
