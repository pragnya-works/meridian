//! Thread timeline: messages, reasoning, tool activity, plans, approvals, and
//! run outcomes, ordered as they happened.

use crate::client::ClientCommand;
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use chrono::{DateTime, Utc};
use egui::{Align, CornerRadius, Frame, Label, Layout, Margin, RichText, Sense, Stroke, Ui, vec2};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use meridian_core::domain::{
    Checkpoint, CheckpointStatus, PermissionDecision, ProviderRequestKind, Run, RunStatus,
    RuntimeRequest, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use serde_json::Value;
use std::collections::HashSet;

const MAX_DIFF_LINES: usize = 400;
const APPROVAL_DIFF_LINES: usize = 40;

/// Mutable view state the timeline needs while drawing.
pub struct TimelineContext<'a> {
    /// Items whose expanded state differs from their default.
    pub toggled: &'a mut HashSet<String>,
    pub markdown: &'a mut CommonMarkCache,
    pub commands: &'a mut Vec<ClientCommand>,
    pub now: DateTime<Utc>,
}

impl TimelineContext<'_> {
    fn is_open(&self, id: &str, default_open: bool) -> bool {
        self.toggled.contains(id) != default_open
    }

    fn toggle(&mut self, id: &str) {
        if !self.toggled.remove(id) {
            self.toggled.insert(id.to_owned());
        }
    }
}

enum Entry<'a> {
    Item(&'a TurnItem),
    Request(&'a RuntimeRequest),
    Outcome(&'a Run),
    Checkpoint(&'a Checkpoint),
}

impl Entry<'_> {
    fn run_id(&self) -> Option<&meridian_core::ids::RunId> {
        match self {
            Self::Item(item) => item.run_id.as_ref(),
            Self::Request(request) => request.run_id.as_ref(),
            Self::Outcome(run) => Some(&run.id),
            Self::Checkpoint(checkpoint) => Some(&checkpoint.run_id),
        }
    }

    fn is_tool(&self) -> bool {
        matches!(self, Self::Item(item) if matches!(item.kind, TurnItemKind::ToolCall | TurnItemKind::CommandOutput))
    }
}

/// Orders items by ordinal, slots approvals in by time, and closes each run
/// that ended badly with an outcome row. Only surface reviewable file changes
/// or a capture failure, not empty snapshots.
fn entries(state: &ThreadState) -> Vec<Entry<'_>> {
    let mut entries = state.turn_items.iter().map(Entry::Item).collect::<Vec<_>>();
    for request in &state.runtime_requests {
        let index = entries
            .iter()
            .position(
                |entry| matches!(entry, Entry::Item(item) if item.created_at > request.created_at),
            )
            .unwrap_or(entries.len());
        entries.insert(index, Entry::Request(request));
    }
    for run in &state.runs {
        if !matches!(
            run.status,
            RunStatus::Failed | RunStatus::Interrupted | RunStatus::Cancelled
        ) {
            continue;
        }
        let index = entries
            .iter()
            .rposition(|entry| entry.run_id() == Some(&run.id))
            .map_or(entries.len(), |index| index + 1);
        entries.insert(index, Entry::Outcome(run));
    }
    for checkpoint in &state.checkpoints {
        if checkpoint.status == CheckpointStatus::Completed
            && checkpoint.files.is_empty()
            && checkpoint_diff(checkpoint).is_empty()
        {
            continue;
        }
        let index = entries
            .iter()
            .rposition(|entry| entry.run_id() == Some(&checkpoint.run_id))
            .map_or(entries.len(), |index| index + 1);
        entries.insert(index, Entry::Checkpoint(checkpoint));
    }
    entries
}

pub fn show(ui: &mut Ui, state: &ThreadState, cx: &mut TimelineContext<'_>) {
    let entries = entries(state);
    let mut previous_tool = false;
    for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
            ui.add_space(if previous_tool && entry.is_tool() {
                4.0
            } else {
                16.0
            });
        }
        previous_tool = entry.is_tool();
        match entry {
            Entry::Item(item) => show_item(ui, item, cx),
            Entry::Request(request) => show_request(ui, request, cx),
            Entry::Outcome(run) => show_outcome(ui, run),
            Entry::Checkpoint(checkpoint) => show_checkpoint(ui, checkpoint, cx),
        }
    }
    if let Some(run) = state.active_run() {
        if !entries.is_empty() {
            ui.add_space(16.0);
        }
        let waiting = state
            .runtime_requests
            .iter()
            .any(|request| request.resolved_at.is_none());
        let has_activity = state.turn_items.iter().any(|item| {
            item.run_id.as_ref() == Some(&run.id) && item.kind != TurnItemKind::UserMessage
        });
        show_working(ui, run, waiting, has_activity, cx.now);
    }
}

fn show_item(ui: &mut Ui, item: &TurnItem, cx: &mut TimelineContext<'_>) {
    let text = item.text.as_deref().unwrap_or("");
    match item.kind {
        TurnItemKind::UserMessage => user_message(ui, text),
        TurnItemKind::AssistantMessage => {
            if text.is_empty() && item.status == TurnItemStatus::Streaming {
                ui.label(RichText::new("…").color(theme::TEXT_MUTED));
            } else {
                CommonMarkViewer::new().show(ui, cx.markdown, text);
            }
        }
        TurnItemKind::Reasoning => reasoning(ui, item, cx),
        TurnItemKind::ToolCall | TurnItemKind::CommandOutput => tool_call(ui, item, cx),
        TurnItemKind::Plan => plan(ui, item),
        TurnItemKind::ProposedPlan => card(ui, theme::SURFACE, theme::BORDER, |ui| {
            header(ui, Icon::List, theme::ACCENT, "Proposed plan");
            ui.add_space(6.0);
            CommonMarkViewer::new().show(ui, cx.markdown, text);
        }),
        TurnItemKind::Error => card(
            ui,
            theme::DANGER_WASH,
            theme::DANGER.gamma_multiply(0.35),
            |ui| {
                ui.horizontal_top(|ui| {
                    widgets::icon(ui, Icon::Alert, 15.0, theme::DANGER);
                    ui.add(Label::new(RichText::new(text).color(theme::TEXT)).wrap());
                });
            },
        ),
        TurnItemKind::Notification
        | TurnItemKind::UserInputRequest
        | TurnItemKind::PermissionRequest => {
            notice(ui, item.title.as_deref().unwrap_or(text));
        }
    }
}

fn user_message(ui: &mut Ui, text: &str) {
    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
        let max_width = (ui.available_width() * 0.82).min(620.0);
        Frame::new()
            .fill(theme::RAISED)
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .corner_radius(CornerRadius {
                nw: 14,
                ne: 14,
                sw: 14,
                se: 4,
            })
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_max_width(max_width);
                ui.add(Label::new(RichText::new(text).color(theme::TEXT_STRONG)).wrap());
            });
    });
}

fn reasoning(ui: &mut Ui, item: &TurnItem, cx: &mut TimelineContext<'_>) {
    let id = item.id.to_string();
    let open = cx.is_open(&id, false);
    let streaming = item.status == TurnItemStatus::Streaming;
    let label = if streaming {
        "Thinking".to_owned()
    } else {
        let seconds = (item.updated_at - item.created_at).num_seconds();
        if seconds >= 1 {
            format!("Thought for {seconds}s")
        } else {
            "Thought briefly".to_owned()
        }
    };
    let response = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let color = if streaming {
                shimmer(ui, theme::TEXT_MUTED)
            } else {
                theme::TEXT_FAINT
            };
            widgets::icon(ui, Icon::Sparkle, 12.0, color);
            ui.label(RichText::new(label).font(theme::medium(12.5)).color(color));
            widgets::icon(
                ui,
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                10.0,
                theme::TEXT_FAINT,
            );
        })
        .response
        .interact(Sense::click());
    if response.clicked() {
        cx.toggle(&id);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if open && let Some(text) = item.text.as_deref() {
        ui.add_space(4.0);
        let inner = Frame::new()
            .inner_margin(Margin {
                left: 14,
                right: 0,
                top: 2,
                bottom: 2,
            })
            .show(ui, |ui| {
                ui.add(
                    Label::new(
                        RichText::new(text)
                            .font(theme::body(13.0))
                            .color(theme::TEXT_MUTED),
                    )
                    .wrap(),
                );
            });
        let rect = inner.response.rect;
        ui.painter().line_segment(
            [
                rect.left_top() + vec2(4.0, 0.0),
                rect.left_bottom() + vec2(4.0, 0.0),
            ],
            Stroke::new(1.0_f32, theme::BORDER_STRONG),
        );
    }
}

/// Pulsing color for things that are still in progress.
fn shimmer(ui: &Ui, color: egui::Color32) -> egui::Color32 {
    let time = ui.input(|input| input.time) as f32;
    color.gamma_multiply(0.55 + 0.45 * (0.5 + 0.5 * (time * 3.0).sin()))
}

fn tool_call(ui: &mut Ui, item: &TurnItem, cx: &mut TimelineContext<'_>) {
    let id = item.id.to_string();
    let payload = item.payload.as_ref().unwrap_or(&Value::Null);
    let kind = payload
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("other");
    let diffs = file_diffs(payload);
    let (added, removed) = diff_stats(&diffs);
    let output = item.text.as_deref().filter(|text| !text.trim().is_empty());
    let has_body = !diffs.is_empty() || output.is_some();
    let open = has_body && cx.is_open(&id, false);
    let title = tool_title(item, kind);

    let frame = Frame::new()
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0_f32, theme::BORDER))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
            if response.hovered() && has_body {
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::same(theme::RADIUS),
                    theme::SURFACE_HOVER,
                );
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(rect.shrink2(vec2(12.0, 0.0)))
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    widgets::icon(ui, tool_icon(kind), 14.0, theme::TEXT_MUTED);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        status_mark(ui, &item.status);
                        if let Some(millis) = payload.get("durationMs").and_then(Value::as_i64) {
                            ui.label(
                                RichText::new(widgets::duration_label(millis))
                                    .font(theme::body(11.5))
                                    .color(theme::TEXT_FAINT),
                            );
                        }
                        if let Some(code) = payload.get("exitCode").and_then(Value::as_i64)
                            && code != 0
                        {
                            ui.label(
                                RichText::new(format!("exit {code}"))
                                    .font(theme::mono(11.5))
                                    .color(theme::DANGER),
                            );
                        }
                        if added + removed > 0 {
                            ui.label(
                                RichText::new(format!("−{removed}"))
                                    .font(theme::mono(11.5))
                                    .color(theme::DIFF_DEL),
                            );
                            ui.label(
                                RichText::new(format!("+{added}"))
                                    .font(theme::mono(11.5))
                                    .color(theme::DIFF_ADD),
                            );
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let font = if kind == "execute" {
                                theme::mono(12.5)
                            } else {
                                theme::medium(13.0)
                            };
                            widgets::truncated(
                                ui,
                                RichText::new(title).font(font).color(theme::TEXT),
                            );
                        });
                    });
                },
            );
            if response.clicked() && has_body {
                cx.toggle(&id);
            }
            if open {
                ui.painter().hline(
                    ui.min_rect().x_range(),
                    ui.cursor().top(),
                    Stroke::new(1.0_f32, theme::BORDER),
                );
                Frame::new().inner_margin(Margin::same(10)).show(ui, |ui| {
                    for diff in &diffs {
                        diff_view(ui, diff, MAX_DIFF_LINES);
                        ui.add_space(6.0);
                    }
                    if let Some(output) = output {
                        code_block(ui, &id, output, 280.0);
                    }
                });
            }
        });
    let _ = frame;
}

fn tool_title(item: &TurnItem, kind: &str) -> String {
    let title = item.title.as_deref().unwrap_or("Tool call");
    if kind == "execute" {
        display_command(title)
    } else {
        title.to_owned()
    }
}

fn tool_icon(kind: &str) -> Icon {
    match kind {
        "execute" => Icon::Terminal,
        "edit" | "delete" | "move" => Icon::Pencil,
        "read" => Icon::File,
        "search" => Icon::Search,
        "fetch" => Icon::Globe,
        _ => Icon::Sparkle,
    }
}

fn status_mark(ui: &mut Ui, status: &TurnItemStatus) {
    match status {
        TurnItemStatus::Pending | TurnItemStatus::Streaming => {
            ui.add(egui::Spinner::new().size(12.0).color(theme::TEXT_MUTED));
        }
        TurnItemStatus::Completed => {
            widgets::icon(ui, Icon::Check, 12.0, theme::SUCCESS);
        }
        TurnItemStatus::Failed => {
            widgets::icon(ui, Icon::Cross, 11.0, theme::DANGER);
        }
        TurnItemStatus::Cancelled => {
            ui.label(
                RichText::new("Skipped")
                    .font(theme::body(11.5))
                    .color(theme::TEXT_FAINT),
            );
        }
    }
}

fn code_block(ui: &mut Ui, id: &str, text: &str, max_height: f32) {
    Frame::new()
        .fill(theme::CODE)
        .corner_radius(CornerRadius::same(theme::RADIUS_SM))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt(("code", id))
                .max_height(max_height)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(text)
                                .font(theme::mono(12.0))
                                .color(theme::TEXT_MUTED),
                        )
                        .wrap(),
                    );
                });
        });
}

fn diff_view(ui: &mut Ui, diff: &FileDiff, max_lines: usize) {
    let (added, removed) = diff_stats(std::slice::from_ref(diff));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        widgets::icon(ui, Icon::File, 12.0, theme::TEXT_MUTED);
        ui.label(
            RichText::new(&diff.path)
                .font(theme::mono(12.0))
                .color(theme::TEXT),
        );
        ui.label(
            RichText::new(format!("+{added}"))
                .font(theme::mono(11.5))
                .color(theme::DIFF_ADD),
        );
        ui.label(
            RichText::new(format!("−{removed}"))
                .font(theme::mono(11.5))
                .color(theme::DIFF_DEL),
        );
    });
    ui.add_space(4.0);
    Frame::new()
        .fill(theme::CODE)
        .corner_radius(CornerRadius::same(theme::RADIUS_SM))
        .inner_margin(Margin::symmetric(0, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            let width = ui.available_width();
            for line in diff.lines.iter().take(max_lines) {
                let (fg, bg, sign) = match line.kind {
                    DiffLineKind::Add => (theme::DIFF_ADD, theme::DIFF_ADD_BG, "+"),
                    DiffLineKind::Remove => (theme::DIFF_DEL, theme::DIFF_DEL_BG, "−"),
                    DiffLineKind::Hunk => (theme::TEXT_FAINT, theme::CODE, ""),
                    DiffLineKind::Context => (theme::TEXT_MUTED, theme::CODE, " "),
                };
                let galley = ui.painter().layout(
                    format!("{sign} {}", line.text),
                    theme::mono(12.0),
                    fg,
                    width - 20.0,
                );
                let (rect, _) =
                    ui.allocate_exact_size(vec2(width, galley.size().y + 2.0), Sense::hover());
                if bg != theme::CODE {
                    ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
                }
                ui.painter()
                    .galley(rect.left_top() + vec2(10.0, 1.0), galley, fg);
            }
            if diff.lines.len() > max_lines {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(format!("… {} more lines", diff.lines.len() - max_lines))
                            .font(theme::body(11.5))
                            .color(theme::TEXT_FAINT),
                    );
                });
            }
        });
}

fn plan(ui: &mut Ui, item: &TurnItem) {
    let payload = item.payload.as_ref().unwrap_or(&Value::Null);
    let entries = payload
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    card(ui, theme::SURFACE, theme::BORDER, |ui| {
        let done = entries
            .iter()
            .filter(|entry| entry.get("status").and_then(Value::as_str) == Some("completed"))
            .count();
        ui.horizontal(|ui| {
            header(ui, Icon::List, theme::ACCENT, "Plan");
            if !entries.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{done} of {}", entries.len()))
                            .font(theme::body(12.0))
                            .color(theme::TEXT_FAINT),
                    );
                });
            }
        });
        if let Some(explanation) = payload.get("explanation").and_then(Value::as_str) {
            ui.add(Label::new(RichText::new(explanation).color(theme::TEXT_MUTED)).wrap());
        }
        ui.add_space(4.0);
        if entries.is_empty() {
            ui.label(item.text.as_deref().unwrap_or(""));
        }
        for entry in &entries {
            let content = entry.get("content").and_then(Value::as_str).unwrap_or("");
            let status = entry
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending");
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (rect, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
                let center = rect.center();
                match status {
                    "completed" => {
                        ui.painter().circle_filled(center, 7.0, theme::ACCENT);
                        widgets::paint_icon(
                            ui,
                            egui::Rect::from_center_size(center, egui::Vec2::splat(8.0)),
                            Icon::Check,
                            theme::ON_ACCENT,
                        );
                    }
                    "in_progress" => {
                        ui.painter().circle_stroke(
                            center,
                            6.5,
                            Stroke::new(1.5_f32, theme::ACCENT),
                        );
                        ui.painter()
                            .circle_filled(center, 3.0, shimmer(ui, theme::ACCENT));
                    }
                    _ => {
                        ui.painter().circle_stroke(
                            center,
                            6.5,
                            Stroke::new(1.2_f32, theme::BORDER_STRONG),
                        );
                    }
                }
                let text = RichText::new(content);
                let text = match status {
                    "completed" => text.color(theme::TEXT_FAINT).strikethrough(),
                    "in_progress" => text.color(theme::TEXT_STRONG),
                    _ => text.color(theme::TEXT_MUTED),
                };
                ui.add(Label::new(text).wrap());
            });
        }
    });
}

fn checkpoint_diff(checkpoint: &Checkpoint) -> &str {
    checkpoint.diff.as_deref().unwrap_or_default().trim()
}

fn show_checkpoint(ui: &mut Ui, checkpoint: &Checkpoint, cx: &mut TimelineContext<'_>) {
    let id = format!("checkpoint:{}", checkpoint.id);
    let failed = checkpoint.status == CheckpointStatus::Failed;
    let open = cx.is_open(&id, false);
    let title = if failed {
        "File changes unavailable".to_owned()
    } else {
        match checkpoint.files.len() {
            0 => "File changes".to_owned(),
            1 => "1 file changed".to_owned(),
            count => format!("{count} files changed"),
        }
    };
    let (response, _) = widgets::row(ui, false, 38.0, &title, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            widgets::icon(
                ui,
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                11.0,
                theme::TEXT_FAINT,
            );
            if failed {
                widgets::icon(ui, Icon::Alert, 13.0, theme::WARNING);
            } else {
                widgets::icon(ui, Icon::File, 13.0, theme::ACCENT);
            }
            ui.label(
                RichText::new(&title)
                    .font(theme::medium(13.0))
                    .color(theme::TEXT_STRONG),
            );
            if !failed {
                let added = checkpoint.added_lines();
                let removed = checkpoint.removed_lines();
                if added > 0 || removed > 0 {
                    ui.label(
                        RichText::new(format!("+{added}"))
                            .font(theme::mono(12.0))
                            .color(theme::DIFF_ADD),
                    );
                    ui.label(
                        RichText::new(format!("−{removed}"))
                            .font(theme::mono(12.0))
                            .color(theme::DIFF_DEL),
                    );
                }
            }
        });
    });
    if response.clicked() {
        cx.toggle(&id);
    }
    if !open {
        return;
    }
    ui.add_space(6.0);
    if failed {
        ui.label(
            RichText::new(
                checkpoint
                    .error
                    .as_deref()
                    .unwrap_or("Meridian could not capture file changes for this turn."),
            )
            .color(theme::DANGER),
        );
        return;
    }
    if !checkpoint.files.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for file in checkpoint.files.iter().take(12) {
                let label = if file.added_lines > 0 || file.removed_lines > 0 {
                    format!(
                        "{} +{} −{}",
                        file.path, file.added_lines, file.removed_lines
                    )
                } else {
                    file.path.clone()
                };
                widgets::pill(ui, &label, theme::TEXT_MUTED, theme::SURFACE_HOVER);
            }
            if checkpoint.files.len() > 12 {
                widgets::pill(
                    ui,
                    &format!("{} more", checkpoint.files.len() - 12),
                    theme::TEXT_MUTED,
                    theme::SURFACE_HOVER,
                );
            }
        });
        ui.add_space(6.0);
    }
    if !checkpoint_diff(checkpoint).is_empty() {
        code_block(ui, &id, checkpoint_diff(checkpoint), 560.0);
    }
}

fn show_request(ui: &mut Ui, request: &RuntimeRequest, cx: &mut TimelineContext<'_>) {
    if request.resolved_at.is_some() {
        resolved_request(ui, request);
        return;
    }
    let payload = request.payload.as_ref().unwrap_or(&Value::Null);
    card(
        ui,
        theme::WARNING_WASH,
        theme::WARNING.gamma_multiply(0.35),
        |ui| {
            ui.horizontal(|ui| {
                header(ui, Icon::Shield, theme::WARNING, "Approval needed");
                widgets::pill(
                    ui,
                    request_kind_label(&request.kind),
                    theme::WARNING,
                    theme::WARNING.gamma_multiply(0.14),
                );
            });
            ui.add_space(8.0);
            if request.kind == ProviderRequestKind::Command {
                code_block(
                    ui,
                    &request.id.to_string(),
                    &display_command(&request.prompt),
                    160.0,
                );
            } else {
                ui.add(Label::new(RichText::new(&request.prompt).color(theme::TEXT_STRONG)).wrap());
            }
            let diffs = file_diffs(payload);
            for diff in &diffs {
                ui.add_space(8.0);
                diff_view(ui, diff, APPROVAL_DIFF_LINES);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let mut decide = |decision| {
                    cx.commands.push(ClientCommand::ResolvePermission {
                        thread_id: request.thread_id.clone(),
                        request_id: request.id.clone(),
                        decision,
                    });
                };
                if widgets::button(ui, ButtonKind::Primary, Some(Icon::Check), "Allow").clicked() {
                    decide(PermissionDecision::Accept);
                }
                if widgets::button(ui, ButtonKind::Secondary, None, "Allow for session").clicked() {
                    decide(PermissionDecision::AcceptForSession);
                }
                if offers_always(payload)
                    && widgets::button(ui, ButtonKind::Secondary, None, "Always allow").clicked()
                {
                    decide(PermissionDecision::AcceptAlways);
                }
                if widgets::button(ui, ButtonKind::Danger, None, "Decline").clicked() {
                    decide(PermissionDecision::Decline);
                }
            });
        },
    );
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
        Some(PermissionDecision::Accept) => (Icon::Check, theme::SUCCESS, "Allowed"),
        Some(PermissionDecision::AcceptForSession) => {
            (Icon::Check, theme::SUCCESS, "Allowed for session")
        }
        Some(PermissionDecision::AcceptAlways) => (Icon::Check, theme::SUCCESS, "Always allowed"),
        Some(PermissionDecision::Decline) => (Icon::Cross, theme::DANGER, "Declined"),
        Some(PermissionDecision::Cancel) | None => (Icon::Cross, theme::TEXT_FAINT, "Cancelled"),
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        widgets::icon(ui, Icon::Shield, 12.0, theme::TEXT_FAINT);
        ui.label(RichText::new(label).font(theme::medium(12.5)).color(color));
        widgets::icon(ui, icon, 10.0, color);
        widgets::truncated(
            ui,
            RichText::new(display_command(&request.prompt))
                .font(theme::body(12.5))
                .color(theme::TEXT_FAINT),
        );
    });
}

fn request_kind_label(kind: &ProviderRequestKind) -> &'static str {
    match kind {
        ProviderRequestKind::Command => "Command",
        ProviderRequestKind::FileRead => "Read",
        ProviderRequestKind::FileChange => "Edit",
        ProviderRequestKind::McpElicitation => "Tool input",
        ProviderRequestKind::Permission => "Permission",
        ProviderRequestKind::UserInput => "Input",
    }
}

fn show_outcome(ui: &mut Ui, run: &Run) {
    let (color, text) = match run.status {
        RunStatus::Failed => (
            theme::DANGER,
            run.error.as_deref().map_or_else(
                || "Run failed".to_owned(),
                |error| format!("Run failed: {error}"),
            ),
        ),
        RunStatus::Interrupted => (theme::TEXT_FAINT, "Stopped".to_owned()),
        _ => (theme::TEXT_FAINT, "Cancelled".to_owned()),
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let icon = if run.status == RunStatus::Failed {
            Icon::Alert
        } else {
            Icon::Stop
        };
        widgets::icon(ui, icon, 12.0, color);
        ui.add(Label::new(RichText::new(text).font(theme::body(12.5)).color(color)).wrap());
    });
}

fn show_working(ui: &mut Ui, run: &Run, waiting: bool, has_activity: bool, now: DateTime<Utc>) {
    let elapsed = (now - run.created_at).num_milliseconds();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if waiting {
            widgets::status_dot(ui, theme::WARNING, true);
            ui.label(
                RichText::new("Waiting for your approval")
                    .font(theme::medium(13.0))
                    .color(theme::WARNING),
            );
        } else {
            ui.add(egui::Spinner::new().size(13.0).color(theme::ACCENT));
            let label = match run.status {
                RunStatus::Interrupting => "Stopping",
                _ if run.started_at.is_none() => "Starting agent",
                _ if !has_activity => "Waiting for agent response",
                _ => "Working",
            };
            ui.label(
                RichText::new(label)
                    .font(theme::medium(13.0))
                    .color(shimmer(ui, theme::TEXT_MUTED)),
            );
        }
        ui.label(
            RichText::new(format_elapsed(elapsed))
                .font(theme::mono(11.5))
                .color(theme::TEXT_FAINT),
        );
    });
}

fn format_elapsed(millis: i64) -> String {
    let seconds = millis.max(0) / 1_000;
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    }
}

fn header(ui: &mut Ui, icon: Icon, color: egui::Color32, title: &str) {
    ui.spacing_mut().item_spacing.x = 8.0;
    widgets::icon(ui, icon, 14.0, color);
    ui.label(
        RichText::new(title)
            .font(theme::semibold(13.5))
            .color(theme::TEXT_STRONG),
    );
}

fn card(ui: &mut Ui, fill: egui::Color32, border: egui::Color32, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn notice(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        let width = ui.available_width();
        let galley =
            ui.painter()
                .layout_no_wrap(text.to_owned(), theme::body(12.0), theme::TEXT_FAINT);
        let (rect, _) = ui.allocate_exact_size(vec2(width, galley.size().y + 4.0), Sense::hover());
        let text_width = galley.size().x.min(width - 40.0);
        let center = rect.center();
        let gap = text_width / 2.0 + 12.0;
        let stroke = Stroke::new(1.0_f32, theme::BORDER);
        ui.painter()
            .hline(rect.left()..=center.x - gap, center.y, stroke);
        ui.painter()
            .hline(center.x + gap..=rect.right(), center.y, stroke);
        ui.painter()
            .galley(center - galley.size() / 2.0, galley, theme::TEXT_FAINT);
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    Add,
    Remove,
    Context,
    Hunk,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub lines: Vec<DiffLine>,
}

/// Extracts file diffs from a tool or approval payload. Codex sends unified
/// diffs under `changes`; ACP agents send old and new text as `diff` content
/// blocks, either directly or under `toolCall`.
pub fn file_diffs(payload: &Value) -> Vec<FileDiff> {
    let mut diffs = vec![];
    if let Some(changes) = payload.get("changes").and_then(Value::as_array) {
        for change in changes {
            let path = change.get("path").and_then(Value::as_str).unwrap_or("file");
            let text = change.get("diff").and_then(Value::as_str).unwrap_or("");
            let added_file = change.get("kind").and_then(Value::as_str) == Some("add");
            diffs.push(FileDiff {
                path: path.to_owned(),
                lines: parse_unified(text, added_file),
            });
        }
    }
    let content = payload
        .get("content")
        .or_else(|| payload.pointer("/toolCall/content"))
        .and_then(Value::as_array);
    for block in content.into_iter().flatten() {
        if block.get("type").and_then(Value::as_str) != Some("diff") {
            continue;
        }
        let path = block.get("path").and_then(Value::as_str).unwrap_or("file");
        let old = block.get("oldText").and_then(Value::as_str).unwrap_or("");
        let new = block.get("newText").and_then(Value::as_str).unwrap_or("");
        let unified = similar::TextDiff::from_lines(old, new)
            .unified_diff()
            .context_radius(3)
            .to_string();
        diffs.push(FileDiff {
            path: path.to_owned(),
            lines: parse_unified(&unified, false),
        });
    }
    diffs
}

fn parse_unified(text: &str, added_file: bool) -> Vec<DiffLine> {
    let is_patch = text
        .lines()
        .any(|line| line.starts_with("@@") || line.starts_with("+++") || line.starts_with("---"));
    if added_file && !is_patch {
        return text
            .lines()
            .map(|line| DiffLine {
                kind: DiffLineKind::Add,
                text: line.to_owned(),
            })
            .collect();
    }
    text.lines()
        .filter(|line| {
            !(line.starts_with("diff --git")
                || line.starts_with("index ")
                || line.starts_with("--- ")
                || line.starts_with("+++ ")
                || line.starts_with("\\ No newline"))
        })
        .map(|line| {
            let (kind, text) = if line.starts_with("@@") {
                (DiffLineKind::Hunk, line)
            } else if let Some(rest) = line.strip_prefix('+') {
                (DiffLineKind::Add, rest)
            } else if let Some(rest) = line.strip_prefix('-') {
                (DiffLineKind::Remove, rest)
            } else {
                (
                    DiffLineKind::Context,
                    line.strip_prefix(' ').unwrap_or(line),
                )
            };
            DiffLine {
                kind,
                text: text.to_owned(),
            }
        })
        .collect()
}

pub fn diff_stats(diffs: &[FileDiff]) -> (usize, usize) {
    diffs
        .iter()
        .flat_map(|diff| &diff.lines)
        .fold((0, 0), |(added, removed), line| match line.kind {
            DiffLineKind::Add => (added + 1, removed),
            DiffLineKind::Remove => (added, removed + 1),
            _ => (added, removed),
        })
}

/// Shows the command a shell wrapper runs: `/bin/zsh -lc 'cargo test'`
/// reads as `cargo test`.
pub fn display_command(command: &str) -> String {
    let trimmed = command.trim();
    let trimmed = trimmed
        .strip_prefix("Run `")
        .and_then(|rest| rest.strip_suffix('`'))
        .unwrap_or(trimmed);
    for flag in [" -lc ", " -c "] {
        if let Some((shell, inner)) = trimmed.split_once(flag) {
            let program = shell.rsplit('/').next().unwrap_or(shell);
            if matches!(program, "sh" | "bash" | "zsh" | "fish") {
                let inner = inner.trim();
                let unquoted = inner
                    .strip_prefix('\'')
                    .and_then(|rest| rest.strip_suffix('\''))
                    .or_else(|| {
                        inner
                            .strip_prefix('"')
                            .and_then(|rest| rest.strip_suffix('"'))
                    })
                    .unwrap_or(inner);
                return unquoted.to_owned();
            }
        }
    }
    trimmed.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_changes_parse_as_unified_diffs() {
        let payload = json!({
            "changes": [{
                "path": "src/lib.rs",
                "kind": "update",
                "diff": "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n fn main() {\n-    old();\n+    new();\n"
            }]
        });
        let diffs = file_diffs(&payload);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diffs[0].path, "src/lib.rs");
        let kinds = diffs[0]
            .lines
            .iter()
            .map(|line| &line.kind)
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                &DiffLineKind::Hunk,
                &DiffLineKind::Context,
                &DiffLineKind::Remove,
                &DiffLineKind::Add
            ]
        );
        assert_eq!(diff_stats(&diffs), (1, 1));
    }

    #[test]
    fn added_files_without_patch_markers_count_as_additions() {
        let payload =
            json!({"changes": [{"path": "new.txt", "kind": "add", "diff": "one\ntwo\n"}]});
        assert_eq!(diff_stats(&file_diffs(&payload)), (2, 0));
    }

    #[test]
    fn acp_diff_blocks_are_diffed_from_old_and_new_text() {
        let payload = json!({
            "toolCall": {"content": [
                {"type": "content", "content": {"type": "text", "text": "ignored"}},
                {"type": "diff", "path": "a.txt", "oldText": "keep\nold\n", "newText": "keep\nnew\nmore\n"}
            ]}
        });
        let diffs = file_diffs(&payload);
        assert_eq!(diffs.len(), 1);
        assert_eq!(diff_stats(&diffs), (2, 1));
    }

    #[test]
    fn shell_wrappers_are_unwrapped_for_display() {
        assert_eq!(display_command("/bin/zsh -lc 'cargo test'"), "cargo test");
        assert_eq!(display_command("bash -c \"ls -la\""), "ls -la");
        assert_eq!(
            display_command("Run `/opt/homebrew/bin/zsh -lc 'rm -rf build'`"),
            "rm -rf build"
        );
        assert_eq!(display_command("git status"), "git status");
        assert_eq!(
            display_command("python -c 'print(1)'"),
            "python -c 'print(1)'"
        );
    }
}
