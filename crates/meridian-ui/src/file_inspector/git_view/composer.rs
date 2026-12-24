use super::actions::actions;
use super::notices::{Tone, notice, operation_notice};
use crate::client::ClientCommand;
use crate::emoji::cluster::{self, Editable};
use crate::file_inspector::git::{self, Draft, Git, Source};
use crate::file_inspector::view::INSET;
use crate::theme;
use crate::widgets::{self, ButtonKind};
use egui::{
    Align, Color32, CornerRadius, Frame, Key, KeyboardShortcut, Label, Layout, Margin, Modifiers,
    Response, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo,
    pos2, vec2,
};
use meridian_core::domain::ThreadState;
use meridian_core::ids::ThreadId;
use meridian_server::git::GitStatus;

pub(crate) struct Dock<'a> {
    pub thread_id: &'a ThreadId,
    pub state: &'a ThreadState,
    pub connected: bool,
}

pub(crate) fn dock(ui: &mut Ui, git: &mut Git, dock: Dock<'_>, commands: &mut Vec<ClientCommand>) {
    let Some(status) = git.status.value.clone() else {
        return;
    };
    let busy = git::busy(dock.state, git) || !dock.connected;
    Frame::new()
        .fill(theme::surface())
        .inner_margin(Margin {
            left: INSET as i8,
            right: INSET as i8,
            top: 12,
            bottom: 14,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 10.0;
            if let Some(refused) = git.refused.clone() {
                if notice(ui, Tone::Danger, "Couldn’t start", &refused, &[]).dismissed {
                    git.refused = None;
                }
            } else if let Some(operation) = git::latest(dock.state, git).cloned() {
                operation_notice(ui, git, &operation, dock.thread_id, commands);
            }
            let uncommitted = git
                .uncommitted
                .value
                .as_ref()
                .is_some_and(|diff| !diff.files.is_empty());
            if git.source == Source::Uncommitted && uncommitted {
                composer(ui, git, &dock, busy, commands);
            }
            actions(ui, git, &status, &dock, busy, uncommitted, commands);
        });
}

fn composer(
    ui: &mut Ui,
    git: &mut Git,
    dock: &Dock<'_>,
    busy: bool,
    commands: &mut Vec<ClientCommand>,
) {
    let id = ui.make_persistent_id(("commit-message", dock.thread_id));
    let drafting = git.commit_draft.running();
    let mut submit = false;
    Frame::new()
        .fill(theme::code())
        .stroke(Stroke::new(
            1.0,
            if ui.memory(|memory| memory.has_focus(id)) {
                theme::border_strong()
            } else {
                theme::border()
            },
        ))
        .corner_radius(theme::RADIUS)
        .inner_margin(Margin {
            left: 10,
            right: 6,
            top: 8,
            bottom: 6,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ScrollArea::vertical()
                .id_salt(("commit-message-scroll", dock.thread_id))
                .max_height(148.0)
                .show(ui, |ui| {
                    let hint = if drafting {
                        "The agent is drafting a message…"
                    } else {
                        "Commit message"
                    };
                    let mut buffer = Editable(&mut git.message);
                    let field = TextEdit::multiline(&mut buffer)
                        .id(id)
                        .frame(Frame::NONE)
                        .margin(Margin::ZERO)
                        .font(theme::body(13.0))
                        .text_color(theme::text_strong())
                        .hint_text(RichText::new(hint).color(theme::text_faint()))
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .interactive(!drafting);
                    let output = cluster::show(ui, field);
                    output.response.widget_info(|| {
                        WidgetInfo::labeled(Role::MultilineTextInput, true, "Commit message")
                    });
                    if output.response.changed() {
                        git.commit_edited = true;
                    }
                    if output.response.has_focus()
                        && ui.input_mut(|input| {
                            input.consume_shortcut(&KeyboardShortcut::new(
                                Modifiers::COMMAND,
                                Key::Enter,
                            ))
                        })
                    {
                        submit = true;
                    }
                });
            let included = git.included().len();
            let working = git::agent_working(dock.state);
            let blocked = if working {
                Some("The agent is editing files. Commit when the turn finishes.")
            } else if git.message.trim().is_empty() {
                Some("Write a commit message first.")
            } else if included == 0 {
                Some("Choose at least one file to commit.")
            } else {
                None
            };
            ui.horizontal(|ui| {
                ui.set_height(28.0);
                ui.spacing_mut().item_spacing.x = 6.0;
                let label = if drafting { "Drafting…" } else { "Draft" };
                let enabled = !drafting && dock.connected && !git.included().is_empty();
                let draft = ui
                    .add_enabled_ui(enabled, |ui| small_button(ui, label))
                    .inner
                    .on_hover_text("Have the thread’s agent write a message from the diff and the conversation");
                if draft.clicked() {
                    git.draft_commit(dock.thread_id, commands);
                }
                if let Draft::Failed(error) = &git.commit_draft {
                    ui.add(
                        Label::new(
                            RichText::new(error)
                                .font(theme::body(11.5))
                                .color(theme::danger()),
                        )
                        .truncate(),
                    );
                } else {
                    let subject = git.message.lines().next().unwrap_or_default().chars().count();
                    if subject > 72 {
                        ui.label(
                            RichText::new(format!("Subject is {subject} characters; 72 reads best"))
                                .font(theme::body(11.5))
                                .color(theme::warning()),
                        );
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = match included {
                        1 => "Commit 1 file".to_owned(),
                        n => format!("Commit {n} files"),
                    };
                    let response = ui
                        .add_enabled_ui(!busy && blocked.is_none(), |ui| {
                            widgets::button(ui, ButtonKind::Primary, None, &label)
                        })
                        .inner;
                    let response = match blocked {
                        Some(reason) => response.on_disabled_hover_text(reason),
                        None => response.on_hover_ui(|ui| {
                            ui.horizontal(|ui| {
                                ui.label("Commit");
                                widgets::keycap(ui, "⌘ ↵");
                            });
                        }),
                    };
                    if response.clicked() || (submit && !busy && blocked.is_none()) {
                        let action = git.commit_action();
                        git.start(dock.thread_id, action, false, commands);
                    }
                });
            });
        });
}

pub(super) fn small_button(ui: &mut Ui, label: &str) -> Response {
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), theme::medium(12.0), theme::text_muted());
    let (rect, response) =
        ui.allocate_exact_size(vec2(galley.size().x + 20.0, 24.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS_SM),
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    let color = if ui.is_enabled() {
        theme::text_muted().lerp_to_gamma(theme::text_strong(), hover)
    } else {
        theme::text_faint()
    };
    ui.painter().galley(
        pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS_SM),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn still_open(
    status: Option<&GitStatus>,
    opened_at: Option<&str>,
    pull_request: &meridian_core::git::PullRequestRef,
) -> bool {
    match status.and_then(|status| status.host_branch.as_ref()) {
        Some(host) => host
            .open_pull_request
            .as_ref()
            .is_some_and(|open| open.number == pull_request.number),
        None => match (opened_at, status.and_then(|status| status.head.as_deref())) {
            (Some(opened_at), Some(head)) => opened_at == head,
            _ => true,
        },
    }
}
