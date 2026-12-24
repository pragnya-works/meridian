use super::composer::small_button;
use super::file_list::{Check, checkbox, plural};
use super::notices::{Tone, notice};
use crate::client::ClientCommand;
use crate::emoji::cluster::{Editable, Field};
use crate::file_inspector::git::{Draft, Git};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, CornerRadius, Frame, Label, Layout, Margin, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, pos2, vec2,
};
use meridian_core::git::GitAction;
use meridian_core::ids::ThreadId;

pub(crate) fn confirm_dialog(
    ctx: &egui::Context,
    git: &mut Git,
    thread_id: &ThreadId,
    commands: &mut Vec<ClientCommand>,
) {
    let Some(confirm) = &git.confirm else {
        return;
    };
    let branch = if confirm.branch.is_empty() {
        "the default branch".to_owned()
    } else {
        confirm.branch.clone()
    };
    let (title, body, label) = match &confirm.action {
        GitAction::Commit { .. } => (
            format!("Commit to {branch}?"),
            format!(
                "This thread works in your project’s checkout, which is on {branch}, the \
                 repository’s default branch. The commit lands there directly instead of on a \
                 branch you can review."
            ),
            format!("Commit to {branch}"),
        ),
        _ => (
            format!("Push {branch}?"),
            format!(
                "This sends your commits straight to {branch}, the repository’s default branch, \
                 without a pull request."
            ),
            format!("Push {branch}"),
        ),
    };
    let mut choice = None;
    let modal = widgets::dialog("git-confirm-default-branch").show(ctx, |ui| {
        ui.set_width(400.0);
        ui.spacing_mut().item_spacing.y = 12.0;
        if widgets::dialog_header(ui, Icon::Alert, &title, "Close", true) {
            choice = Some(false);
        }
        ui.label(
            RichText::new(body)
                .font(theme::body(13.0))
                .color(theme::text_muted()),
        );
        ui.add_space(4.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if widgets::button(ui, ButtonKind::Primary, None, &label).clicked() {
                choice = Some(true);
            }
            if widgets::button(ui, ButtonKind::Secondary, None, "Cancel").clicked() {
                choice = Some(false);
            }
        });
    });
    if modal.should_close() && choice.is_none() {
        choice = Some(false);
    }
    match choice {
        Some(true) => {
            if let Some(confirm) = git.confirm.take() {
                git.start(thread_id, confirm.action, true, commands);
            }
        }
        Some(false) => git.confirm = None,
        None => {}
    }
}

pub(crate) fn pull_request_dialog(
    ctx: &egui::Context,
    git: &mut Git,
    thread_id: &ThreadId,
    busy: bool,
    commands: &mut Vec<ClientCommand>,
) {
    let Some(status) = git.status.value.clone() else {
        return;
    };
    if git.pull_request.is_none() {
        return;
    }
    let mut close = false;
    let mut create = false;
    let mut redraft = false;
    let host = status
        .hosting
        .as_ref()
        .map_or("the host", |hosting| hosting.name.as_str())
        .to_owned();
    let supports_draft = status
        .hosting
        .as_ref()
        .is_some_and(|hosting| hosting.capabilities.draft_pull_requests);
    let modal = widgets::dialog("git-pull-request").show(ctx, |ui| {
        let Some(form) = git.pull_request.as_mut() else {
            return;
        };
        ui.set_width(520.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        if widgets::dialog_header(ui, Icon::PullRequest, "Open a pull request", "Close", true) {
            close = true;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            branch_chip(ui, status.branch.as_deref().unwrap_or("HEAD"), 190.0);
            ui.label(
                RichText::new("\u{2192}")
                    .font(theme::body(13.0))
                    .color(theme::text_faint()),
            );
            branch_chip(
                ui,
                status
                    .base
                    .as_ref()
                    .map_or("the default branch", |base| base.name.as_str()),
                140.0,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(base) = &status.base {
                    ui.label(
                        RichText::new(format!("{} on {host}", plural(base.ahead, "commit")))
                            .font(theme::body(12.0))
                            .color(theme::text_faint()),
                    );
                }
            });
        });
        if let Some(hint) = status
            .hosting
            .as_ref()
            .and_then(|host| host.setup_hint.as_deref())
        {
            notice(ui, Tone::Danger, "Setup needed", hint, &[]);
        }
        let drafting = form.drafting.running();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            field_label(ui, "Title");
            if form.kept {
                ui.label(
                    RichText::new("Kept from the attempt that failed")
                        .font(theme::body(11.5))
                        .color(theme::text_faint()),
                );
            }
        });
        let title_id = ui.make_persistent_id("git-pr-title");
        widgets::input_bar().show(ui, |ui| {
            let response = ui.add_enabled(
                !drafting,
                Field(
                    widgets::bar_text(
                        &mut Editable(&mut form.title),
                        if drafting {
                            "The agent is writing a title…"
                        } else {
                            "A short summary of the change"
                        },
                    )
                    .id(title_id)
                    .desired_width(f32::INFINITY),
                ),
            );
            if response.changed() {
                form.edited = true;
            }
            if std::mem::take(&mut form.focus) && !drafting {
                response.request_focus();
            }
        });
        field_label(ui, "Description");
        Frame::new()
            .fill(theme::code())
            .stroke(Stroke::new(1.0, theme::border()))
            .corner_radius(theme::RADIUS)
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("git-pr-body")
                    .max_height(220.0)
                    .show(ui, |ui| {
                        let response = ui.add_enabled(
                            !drafting,
                            Field(
                                TextEdit::multiline(&mut Editable(&mut form.body))
                                    .frame(Frame::NONE)
                                    .margin(Margin::ZERO)
                                    .font(theme::body(13.0))
                                    .text_color(theme::text_strong())
                                    .hint_text(
                                        RichText::new(if drafting {
                                            "The agent is reading the branch…"
                                        } else {
                                            "What changed and why. Markdown works."
                                        })
                                        .color(theme::text_faint()),
                                    )
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY),
                            ),
                        );
                        if response.changed() {
                            form.edited = true;
                        }
                    });
            });
        if let Draft::Failed(error) = &form.drafting {
            ui.label(
                RichText::new(format!("Couldn’t draft: {error}"))
                    .font(theme::body(12.0))
                    .color(theme::danger()),
            );
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let label = if drafting {
                "Drafting\u{2026}"
            } else {
                "Redraft"
            };
            if ui
                .add_enabled_ui(!drafting, |ui| small_button(ui, label))
                .inner
                .on_hover_text("Have the thread\u{2019}s agent write the title and description")
                .clicked()
            {
                redraft = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let ready = !form.title.trim().is_empty() && !drafting && !busy;
                let response = ui
                    .add_enabled_ui(ready, |ui| {
                        widgets::button(ui, ButtonKind::Primary, None, "Create pull request")
                    })
                    .inner;
                if response.clicked() {
                    create = true;
                }
                if widgets::button(ui, ButtonKind::Secondary, None, "Cancel").clicked() {
                    close = true;
                }
                if supports_draft {
                    ui.add_space(4.0);
                    let state = if form.draft { Check::On } else { Check::Off };
                    let label = ui.add(
                        Label::new(
                            RichText::new("Open as draft")
                                .font(theme::body(13.0))
                                .color(theme::text()),
                        )
                        .sense(Sense::click()),
                    );
                    let tick = checkbox(ui, state, "Open as a draft pull request");
                    if tick.clicked() || label.clicked() {
                        form.draft = !form.draft;
                    }
                }
            });
        });
    });
    if modal.should_close() {
        close = true;
    }
    if redraft {
        git.redraft_pull_request(thread_id, commands);
    }
    if create && let Some(form) = git.pull_request.take() {
        git.start(
            thread_id,
            GitAction::CreatePullRequest {
                title: form.title.trim().to_owned(),
                body: form.body.trim().to_owned(),
                draft: form.draft,
            },
            false,
            commands,
        );
    } else if close {
        git.pull_request = None;
    }
}

fn field_label(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::medium(12.0))
            .color(theme::text_muted()),
    );
}

fn branch_chip(ui: &mut Ui, name: &str, width: f32) {
    let galley = widgets::single_line(ui, name, theme::mono(11.5), theme::text(), width - 16.0);
    let (rect, response) =
        ui.allocate_exact_size(vec2(galley.size().x + 16.0, 24.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS_SM),
        theme::code(),
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::text(),
    );
    response.on_hover_text(name);
}
