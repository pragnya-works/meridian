//! What an agent asks the user for: an open approval, and the one line that is
//! left of a request once it is settled.

use super::{TimelineContext, diff_view, display_command, subagent};
use crate::client::ClientCommand;
use crate::diff::file_diffs;
use crate::selection;
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::epaint::Shadow;
use egui::{
    Align, Align2, CornerRadius, Frame, Id, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2, vec2,
};
use meridian_core::domain::{PermissionDecision, ProviderRequestKind, RuntimeRequest};
use meridian_core::user_input::InputStatus;
use serde_json::Value;

const DIFF_LINES: usize = 40;
const PAD: i8 = 16;

pub(super) fn show(
    ui: &mut Ui,
    request: &RuntimeRequest,
    asker: Option<&str>,
    cx: &mut TimelineContext<'_>,
) {
    if request.kind == ProviderRequestKind::UserInput {
        let (label, color, icon) = match request.input_status {
            None => ("Question closed", theme::text_muted(), Icon::Question),
            Some(InputStatus::Sending) => {
                ("Sending response…", theme::text_muted(), Icon::Question)
            }
            Some(InputStatus::Sent) => ("Answers sent", theme::text_muted(), Icon::Check),
            Some(InputStatus::Skipped) => ("Question skipped", theme::text_muted(), Icon::Cross),
            Some(InputStatus::Closed) => ("Question closed", theme::text_muted(), Icon::Cross),
            Some(InputStatus::Unconfirmed) => {
                ("Answer delivery unconfirmed", theme::warning(), Icon::Alert)
            }
        };
        let summary = request
            .payload
            .as_ref()
            .and_then(|payload| payload.pointer("/questions/0/prompt"))
            .and_then(Value::as_str);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            widgets::icon(ui, icon, widgets::ICON_INLINE, color);
            ui.label(RichText::new(label).font(theme::medium(13.0)).color(color));
            if let Some(prompt) = summary {
                widgets::truncated(
                    ui,
                    RichText::new(prompt)
                        .font(theme::body(13.0))
                        .color(theme::text_faint()),
                )
                .on_hover_text(prompt);
            }
        });
        return;
    }
    if request.resolved_at.is_some() {
        resolved_request(ui, request);
        return;
    }
    approval(ui, request, asker, cx);
}

/// What the agent wants to do, in full, and the answers to it. The request
/// reads from edge to edge so that nothing competes with it.
fn approval(
    ui: &mut Ui,
    request: &RuntimeRequest,
    asker: Option<&str>,
    cx: &mut TimelineContext<'_>,
) {
    let payload = request.payload.as_ref().unwrap_or(&Value::Null);
    Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::border_strong()))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .shadow(Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: theme::shadow(56),
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            Frame::new()
                .inner_margin(Margin::symmetric(PAD, 14))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(question(&request.kind))
                                .font(theme::semibold(14.0))
                                .color(theme::text_strong()),
                        );
                        if let Some(asker) = asker {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                subagent::label(ui, asker);
                            });
                        }
                    });
                });
            if request.kind == ProviderRequestKind::Command {
                command(ui, request);
            } else {
                Frame::new()
                    .inner_margin(Margin {
                        bottom: 14,
                        ..Margin::symmetric(PAD, 0)
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        selection::text(
                            ui,
                            Id::unique((&request.id, "prompt")),
                            RichText::new(&request.prompt)
                                .font(theme::body(13.5))
                                .color(theme::text()),
                        );
                        for (index, diff) in file_diffs(payload).iter().enumerate() {
                            ui.add_space(10.0);
                            let key = Id::unique((&request.id, "diff", index));
                            diff_view(ui, key, diff, DIFF_LINES, None, cx.file_selection);
                        }
                    });
                rule(ui);
            }
            if let Some(decision) = answers(ui, offers_always(payload)) {
                cx.commands.push(ClientCommand::ResolvePermission {
                    thread_id: request.thread_id.clone(),
                    request_id: request.id.clone(),
                    decision,
                });
            }
        });
}

fn question(kind: &ProviderRequestKind) -> &'static str {
    match kind {
        ProviderRequestKind::Command => "Run this command?",
        ProviderRequestKind::FileRead => "Read this file?",
        ProviderRequestKind::FileChange => "Make this change?",
        ProviderRequestKind::McpElicitation
        | ProviderRequestKind::Permission
        | ProviderRequestKind::UserInput => "Allow this?",
    }
}

fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, (1.0, theme::border()));
}

/// The command on a band across the whole card.
fn command(ui: &mut Ui, request: &RuntimeRequest) {
    rule(ui);
    Frame::new()
        .fill(theme::code())
        // The card's outline stays in view beside the band.
        .outer_margin(Margin::symmetric(1, 0))
        .inner_margin(Margin::symmetric(PAD - 1, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt(("command", request.id.to_string()))
                .auto_shrink([false, true])
                .max_height(180.0)
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        // Painted, so copying the command leaves it out.
                        let (slot, _) = ui.allocate_exact_size(vec2(18.0, 20.0), Sense::hover());
                        ui.painter().text(
                            slot.left_center(),
                            Align2::LEFT_CENTER,
                            "$",
                            theme::mono(13.0),
                            theme::text_faint(),
                        );
                        ui.vertical(|ui| {
                            selection::text(
                                ui,
                                Id::unique((&request.id, "command")),
                                RichText::new(display_command(&request.prompt))
                                    .font(theme::mono(13.0))
                                    .line_height(Some(20.0))
                                    .color(theme::text_strong()),
                            );
                        });
                    });
                });
        });
    rule(ui);
}

/// One row of answers, the likeliest at the end and the refusal well apart.
/// Where a row is too narrow for that, they wrap in reading order.
fn answers(ui: &mut Ui, always: bool) -> Option<PermissionDecision> {
    let mut choices = vec![
        (PermissionDecision::Accept, ButtonKind::Primary, "Allow"),
        (
            PermissionDecision::AcceptForSession,
            ButtonKind::Secondary,
            "Allow for session",
        ),
    ];
    if always {
        choices.push((
            PermissionDecision::AcceptAlways,
            ButtonKind::Secondary,
            "Always allow",
        ));
    }
    choices.push((PermissionDecision::Decline, ButtonKind::Ghost, "Decline"));
    let gap = 8.0;
    let needed = choices
        .iter()
        .map(|(_, _, label)| widgets::button_width(ui, None, label) + gap)
        .sum::<f32>();
    let mut chosen = None;
    let mut offer = |ui: &mut Ui, (decision, kind, label): (_, _, &str)| {
        if widgets::button(ui, kind, None, label).clicked() {
            chosen = Some(decision);
        }
    };
    let mut margin = Margin::same(12);
    let wraps = needed + margin.sum().x > ui.available_width();
    if !wraps {
        // The refusal's text, not its button, lines up with the request.
        margin.left = PAD - 12;
    }
    Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(gap);
        if wraps {
            ui.horizontal_wrapped(|ui| {
                for choice in choices {
                    offer(ui, choice);
                }
            });
            return;
        }
        let refusal = choices.pop();
        ui.horizontal(|ui| {
            if let Some(refusal) = refusal {
                offer(ui, refusal);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for choice in choices {
                    offer(ui, choice);
                }
            });
        });
    });
    chosen
}

fn offers_always(payload: &Value) -> bool {
    payload
        .get("options")
        .and_then(Value::as_array)
        .is_some_and(|options| {
            options
                .iter()
                .any(|option| option.get("kind").and_then(Value::as_str) == Some("allow_always"))
        })
}

fn resolved_request(ui: &mut Ui, request: &RuntimeRequest) {
    let (icon, color, label) = match request.decision {
        Some(PermissionDecision::Accept) => (Icon::Check, theme::text_muted(), "Allowed"),
        Some(PermissionDecision::AcceptForSession) => {
            (Icon::Check, theme::text_muted(), "Allowed for session")
        }
        Some(PermissionDecision::AcceptAlways) => {
            (Icon::Check, theme::text_muted(), "Always allowed")
        }
        Some(PermissionDecision::Decline) => (Icon::Cross, theme::danger(), "Declined"),
        Some(PermissionDecision::Cancel) | None => (Icon::Cross, theme::text_faint(), "Cancelled"),
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        widgets::icon(ui, icon, widgets::ICON_INLINE, color);
        ui.label(RichText::new(label).font(theme::medium(13.0)).color(color));
        widgets::truncated(
            ui,
            RichText::new(display_command(&request.prompt))
                .font(theme::mono(12.0))
                .color(theme::text_faint()),
        );
    });
}
