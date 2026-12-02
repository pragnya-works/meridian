//! Thread timeline: messages, reasoning, tool activity, plans, approvals, and
//! run outcomes, ordered as they happened.

use crate::client::ClientCommand;
use crate::preview::{Preview, PreviewJobs};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use chrono::{DateTime, Utc};
use egui::{Align, CornerRadius, Frame, Label, Layout, Margin, RichText, Sense, Stroke, Ui, vec2};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use meridian_core::domain::{
    Checkpoint, CheckpointStatus, Message, PermissionDecision, ProviderRequestKind, Run, RunStatus,
    RuntimeRequest, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::TurnItemId;
use meridian_core::user_input::InputStatus;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

const MAX_DIFF_LINES: usize = 400;
const APPROVAL_DIFF_LINES: usize = 40;

/// Mutable view state the timeline needs while drawing.
pub struct TimelineContext<'a> {
    /// Items whose expanded state differs from their default.
    pub toggled: &'a mut HashSet<String>,
    pub markdown: &'a mut CommonMarkCache,
    pub commands: &'a mut Vec<ClientCommand>,
    pub preview: &'a mut Option<Preview>,
    pub preview_jobs: &'a PreviewJobs,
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
    let pending = state
        .runs
        .iter()
        .filter(|run| matches!(run.status, RunStatus::Queued | RunStatus::Steering))
        .map(|run| &run.id)
        .collect::<HashSet<_>>();
    let mut entries = state
        .turn_items
        .iter()
        .filter(|item| {
            item.kind != TurnItemKind::UserMessage
                || (item.status != TurnItemStatus::Cancelled
                    && item
                        .run_id
                        .as_ref()
                        .is_none_or(|run_id| !pending.contains(run_id)))
        })
        .map(Entry::Item)
        .collect::<Vec<_>>();
    for request in &state.runtime_requests {
        if request.kind == ProviderRequestKind::UserInput && request.resolved_at.is_none() {
            continue;
        }
        let index = entries
            .iter()
            .position(
                |entry| matches!(entry, Entry::Item(item) if item.created_at > request.created_at),
            )
            .unwrap_or(entries.len());
        entries.insert(index, Entry::Request(request));
    }
    for run in &state.runs {
        if (run.status == RunStatus::Cancelled && run.started_at.is_none())
            || !matches!(
                run.status,
                RunStatus::Failed | RunStatus::Interrupted | RunStatus::Cancelled
            )
        {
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
            Entry::Item(item) => show_item(ui, item, state, cx),
            Entry::Request(request) => show_request(ui, request, cx),
            Entry::Outcome(run) => show_outcome(ui, run),
            Entry::Checkpoint(checkpoint) => show_checkpoint(ui, checkpoint, cx),
        }
    }
    if let Some(run) = state.active_run().filter(|run| {
        run.status != RunStatus::Queued
            || !state
                .thread
                .as_ref()
                .is_some_and(|thread| thread.queue_paused)
    }) {
        if !entries.is_empty() {
            ui.add_space(16.0);
        }
        let waiting = state
            .runtime_requests
            .iter()
            .filter(|request| {
                request.resolved_at.is_none() && request.run_id.as_ref() == Some(&run.id)
            })
            .map(|request| &request.kind)
            .max_by_key(|kind| **kind == ProviderRequestKind::UserInput);
        let has_activity = state.turn_items.iter().any(|item| {
            item.run_id.as_ref() == Some(&run.id) && item.kind != TurnItemKind::UserMessage
        });
        show_working(ui, run, waiting, has_activity, cx.now);
    }
}

fn show_item(ui: &mut Ui, item: &TurnItem, state: &ThreadState, cx: &mut TimelineContext<'_>) {
    let text = item.text.as_deref().unwrap_or("");
    match item.kind {
        TurnItemKind::UserMessage => {
            let message = item
                .payload
                .as_ref()
                .and_then(|payload| payload.get("message_id"))
                .and_then(serde_json::Value::as_str)
                .and_then(|id| {
                    state
                        .messages
                        .iter()
                        .find(|message| message.id.as_str() == id)
                });
            if let Some(preview) = user_message(ui, text, message, cx.preview_jobs) {
                *cx.preview = Some(preview);
            }
            if !text.is_empty() {
                copy_message(ui, item, text, "Copy message");
            }
        }
        TurnItemKind::AssistantMessage => {
            if text.is_empty() && item.status == TurnItemStatus::Streaming {
                ui.label(RichText::new("…").color(theme::TEXT_MUTED));
            } else {
                show_markdown(ui, cx.markdown, &item.id, text);
            }
            if !text.is_empty() {
                ui.horizontal(|ui| {
                    let copy = copy_message(ui, item, text, "Copy response");
                    if item.status == TurnItemStatus::Completed && ui.is_rect_visible(copy.rect) {
                        show_response_rate(ui, state, item, text);
                    }
                });
            }
        }
        TurnItemKind::Reasoning => reasoning(ui, item, cx),
        TurnItemKind::ToolCall | TurnItemKind::CommandOutput => tool_call(ui, item, cx),
        TurnItemKind::Plan => plan(ui, item),
        TurnItemKind::ProposedPlan => card(ui, theme::SURFACE, theme::BORDER, |ui| {
            header(ui, Icon::List, theme::ACCENT, "Proposed plan");
            ui.add_space(6.0);
            show_markdown(ui, cx.markdown, &item.id, text);
            if !text.is_empty() {
                copy_message(ui, item, text, "Copy plan");
            }
        }),
        TurnItemKind::Error => card(
            ui,
            theme::DANGER_WASH,
            theme::DANGER.gamma_multiply(0.35),
            |ui| {
                ui.horizontal_top(|ui| {
                    widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::DANGER);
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

fn copy_message(ui: &mut Ui, item: &TurnItem, text: &str, label: &str) -> egui::Response {
    const FEEDBACK_SECONDS: f64 = 1.25;
    let id = egui::Id::unique((&item.id, "copied"));
    let now = ui.input(|input| input.time);
    let copied = ui.data(|data| data.get_temp::<f64>(id));
    let (icon, tooltip) = match copied.filter(|&until| until > now) {
        Some(until) => {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(until - now));
            (Icon::Check, "Copied")
        }
        None => (Icon::Copy, label),
    };
    let response = widgets::icon_button(ui, icon, 24.0, tooltip);
    if response.clicked() {
        ui.ctx().copy_text(text.to_owned());
        ui.data_mut(|data| data.insert_temp(id, now + FEEDBACK_SECONDS));
        ui.ctx().request_repaint();
    }
    response
}

#[derive(Clone, Copy)]
enum ResponseRate {
    Stream(f64),
    TurnAverage(f64),
}

fn show_response_rate(ui: &mut Ui, state: &ThreadState, item: &TurnItem, text: &str) {
    let id = egui::Id::unique((&item.id, item.updated_at, "response_rate"));
    let cached = ui.data(|data| data.get_temp::<ResponseRate>(id));
    let Some(rate) = cached.or_else(|| {
        let rate = streamed_rate(item, text)
            .map(ResponseRate::Stream)
            .or_else(|| turn_average(state, item, text).map(ResponseRate::TurnAverage))?;
        ui.data_mut(|data| data.insert_temp(id, rate));
        Some(rate)
    }) else {
        return;
    };
    let (label, tooltip) = match rate {
        ResponseRate::Stream(rate) => (
            format!("≈{rate:.1} tok/s"),
            "Estimated output tokens per second between the first and last timed text chunks.",
        ),
        ResponseRate::TurnAverage(rate) => (
            format!("≈{rate:.1} tok/s avg"),
            "Not enough timed text to measure streaming speed. This estimate uses the full turn duration, including thinking and tool time.",
        ),
    };
    ui.label(
        RichText::new(label)
            .font(theme::mono(11.5))
            .color(theme::TEXT_MUTED),
    )
    .on_hover_text(tooltip);
}

fn streamed_rate(item: &TurnItem, text: &str) -> Option<f64> {
    let timing = item.assistant_stream_timing()?;
    if timing.elapsed_ms < 100 || timing.streamed_bytes <= timing.first_chunk_bytes {
        return None;
    }
    // Tokenize the whole prefix so merges across chunk boundaries count once.
    let prefix = text.get(..timing.streamed_bytes)?;
    let first = prefix.get(..timing.first_chunk_bytes)?;
    let tokenizer = tiktoken_rs::o200k_base_singleton();
    let tokens = tokenizer
        .count_ordinary(prefix)
        .checked_sub(tokenizer.count_ordinary(first))?;
    (tokens > 0).then(|| tokens as f64 * 1_000.0 / timing.elapsed_ms as f64)
}

fn turn_average(state: &ThreadState, item: &TurnItem, text: &str) -> Option<f64> {
    let run_id = item.run_id.as_ref()?;
    let run = state.runs.iter().find(|run| &run.id == run_id)?;
    let seconds = (run.completed_at? - run.started_at?)
        .to_std()
        .ok()?
        .as_secs_f64();
    (seconds > 0.0)
        .then(|| tiktoken_rs::o200k_base_singleton().count_ordinary(text) as f64 / seconds)
}

fn show_markdown(ui: &mut Ui, cache: &mut CommonMarkCache, item_id: &TurnItemId, text: &str) {
    // CommonMark numbers tables from zero in each document. Scope their widget
    // IDs to the item so layout and scroll state stay separate as text streams.
    ui.push_id(("markdown", item_id), |ui| {
        // CommonMark aligns markers to a body line and centers item text
        // inside a horizontal row sized by interact_size.
        ui.spacing_mut().interact_size.y = ui.text_style_height(&egui::TextStyle::Body);
        CommonMarkViewer::new().show(ui, cache, text);
    });
}

fn user_message(
    ui: &mut Ui,
    text: &str,
    message: Option<&Message>,
    jobs: &PreviewJobs,
) -> Option<Preview> {
    let max_width = (ui.available_width() * 0.82).min(620.0);
    Frame::new()
        .fill(theme::RAISED)
        .stroke(Stroke::new(1.0_f32, theme::BORDER))
        .corner_radius(CornerRadius {
            nw: 14,
            ne: 14,
            sw: 4,
            se: 14,
        })
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_max_width(max_width);
            if !text.is_empty() {
                ui.add(Label::new(RichText::new(text).color(theme::TEXT_STRONG)).wrap());
            }
            let mut preview = None;
            if let Some(message) = message.filter(|message| !message.attachments.is_empty()) {
                widgets::attachment_row(ui, |ui| {
                    for index in 0..message.attachments.len() {
                        if jobs.sent_button(ui, message, index).clicked() {
                            preview = Some(Preview::sent(message, index));
                        }
                    }
                });
            }
            preview
        })
        .inner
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
            ui.label(RichText::new(label).font(theme::medium(12.5)).color(color));
            widgets::icon(
                ui,
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                widgets::ICON_INDICATOR,
                theme::TEXT_MUTED,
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
    let kind = payload["kind"].as_str().unwrap_or("other");
    let title = tool_title(item, kind);
    let output = item.text.as_deref().filter(|text| !text.trim().is_empty());
    let command = (kind == "execute" && !title.is_empty()).then_some(title.as_str());
    let has_diffs = payload["changes"]
        .as_array()
        .is_some_and(|changes| !changes.is_empty())
        || diff_content(payload).any(|block| block["type"] == "diff");
    let can_expand = command.is_some() || output.is_some() || has_diffs;
    let open = can_expand && cx.is_open(&id, false);

    let (status, color) = match item.status {
        TurnItemStatus::Pending => ("Queued", theme::TEXT_MUTED),
        TurnItemStatus::Streaming => ("Running", theme::ACCENT_STRONG),
        TurnItemStatus::Completed => ("Done", theme::SUCCESS),
        TurnItemStatus::Failed => ("Failed", theme::DANGER),
        TurnItemStatus::Cancelled => ("Skipped", theme::TEXT_MUTED),
    };
    let category = match (kind, &item.kind) {
        ("execute", _) => "Command",
        ("edit" | "delete" | "move", _) => "File changes",
        ("read", _) => "Read files",
        ("search", _) => "Search",
        ("fetch", _) => "Fetch",
        (_, TurnItemKind::CommandOutput) => "Command output",
        _ => "Tool call",
    };
    let border = match item.status {
        TurnItemStatus::Failed | TurnItemStatus::Streaming => color.gamma_multiply(0.42),
        _ if open => theme::BORDER_STRONG,
        _ => theme::BORDER,
    };
    Frame::new()
        .fill(theme::SURFACE)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .show(ui, |ui| {
            let width = ui.available_width();
            let sense = if can_expand {
                Sense::click()
            } else {
                Sense::hover()
            };
            let (rect, response) = ui.allocate_exact_size(vec2(width, 52.0), sense);
            if can_expand {
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        ui.is_enabled(),
                        format!("{category}: {title}"),
                    )
                });
                if response.hovered() || response.has_focus() {
                    ui.painter()
                        .rect_filled(rect, theme::RADIUS, theme::SURFACE_HOVER);
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
            let tile = egui::Rect::from_center_size(
                egui::pos2(rect.left() + 25.0, rect.center().y),
                vec2(28.0, 28.0),
            );
            ui.painter()
                .rect_filled(tile, theme::RADIUS_SM, theme::RAISED);
            widgets::paint_icon(
                ui,
                egui::Rect::from_center_size(tile.center(), egui::Vec2::splat(widgets::ICON_LABEL)),
                tool_icon(kind),
                theme::TEXT_MUTED,
            );
            let header = egui::Rect::from_min_max(
                rect.left_top() + vec2(48.0, 7.0),
                rect.right_top() + vec2(-12.0, 24.0),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(header)
                    .layout(Layout::right_to_left(Align::Center)),
                |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(header));
                    if can_expand {
                        widgets::icon(
                            ui,
                            if open {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            },
                            widgets::ICON_INDICATOR,
                            theme::TEXT_MUTED,
                        );
                    }
                    ui.label(RichText::new(status).font(theme::medium(11.5)).color(color));
                    if item.status == TurnItemStatus::Streaming {
                        ui.add(egui::Spinner::new().size(10.0).color(color));
                    }
                    if let Some(millis) = payload["durationMs"].as_i64() {
                        ui.label(
                            RichText::new(widgets::duration_label(millis))
                                .font(theme::mono(11.0))
                                .color(theme::TEXT_MUTED),
                        );
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        widgets::truncated(
                            ui,
                            RichText::new(category)
                                .font(theme::medium(12.0))
                                .color(theme::TEXT_MUTED),
                        );
                    });
                },
            );
            let font = if command.is_some() {
                theme::mono(12.5)
            } else {
                theme::medium(13.0)
            };
            let galley = widgets::single_line(ui, &title, font, theme::TEXT_STRONG, header.width());
            let text_pos = egui::pos2(header.left(), rect.top() + 36.0 - galley.size().y / 2.0);
            ui.painter()
                .with_clip_rect(rect)
                .galley(text_pos, galley, theme::TEXT_STRONG);
            ui.advance_cursor_after_rect(rect);
            let response = response.on_hover_text(&title);
            if can_expand && response.clicked() {
                cx.toggle(&id);
            }
            if open {
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom(),
                    Stroke::new(1.0_f32, theme::BORDER),
                );
                Frame::new().inner_margin(Margin::same(10)).show(ui, |ui| {
                    if let Some(command) = command {
                        ui.horizontal_wrapped(|ui| {
                            if let Some(code) = payload["exitCode"].as_i64() {
                                ui.label(
                                    RichText::new(format!("Exit code {code}"))
                                        .font(theme::mono(11.5))
                                        .color(if code == 0 {
                                            theme::TEXT_MUTED
                                        } else {
                                            theme::DANGER
                                        }),
                                );
                            }
                            if let Some(cwd) = payload["cwd"].as_str() {
                                widgets::truncated(
                                    ui,
                                    RichText::new(cwd)
                                        .font(theme::mono(11.5))
                                        .color(theme::TEXT_MUTED),
                                )
                                .on_hover_text(cwd);
                            }
                        });
                        code_block(ui, &format!("{id}:command"), command, 100.0, false);
                    }
                    if has_diffs {
                        for diff in file_diffs(payload) {
                            diff_view(ui, &diff, MAX_DIFF_LINES);
                        }
                    }
                    if let Some(output) = output {
                        ui.label(
                            RichText::new("Output")
                                .font(theme::medium(12.0))
                                .color(theme::TEXT_MUTED),
                        );
                        code_block(
                            ui,
                            &id,
                            output,
                            220.0,
                            item.status == TurnItemStatus::Streaming,
                        );
                    }
                });
            }
        });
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
        _ => Icon::Wrench,
    }
}

fn code_block(ui: &mut Ui, id: &str, text: &str, max_height: f32, follow_tail: bool) {
    Frame::new()
        .fill(theme::CODE)
        .corner_radius(CornerRadius::same(theme::RADIUS_SM))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt(("code", id))
                .max_height(max_height)
                .stick_to_bottom(follow_tail)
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
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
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
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            widgets::icon(ui, Icon::File, widgets::ICON_INLINE, theme::TEXT_MUTED);
            widgets::truncated(
                ui,
                RichText::new(&diff.path)
                    .font(theme::mono(12.0))
                    .color(theme::TEXT),
            )
            .on_hover_text(&diff.path);
        });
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
                            egui::Rect::from_center_size(center, egui::Vec2::splat(12.0)),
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
                widgets::ICON_INDICATOR,
                theme::TEXT_MUTED,
            );
            if failed {
                widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::WARNING);
            } else {
                widgets::icon(ui, Icon::File, widgets::ICON_INLINE, theme::ACCENT);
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
        code_block(ui, &id, checkpoint_diff(checkpoint), 560.0, false);
    }
}

fn show_request(ui: &mut Ui, request: &RuntimeRequest, cx: &mut TimelineContext<'_>) {
    if request.kind == ProviderRequestKind::UserInput {
        let (label, color, icon) = match request.input_status {
            None => ("Question closed", theme::TEXT_MUTED, Icon::Question),
            Some(InputStatus::Sending) => ("Sending response…", theme::TEXT_MUTED, Icon::Question),
            Some(InputStatus::Sent) => ("Answers sent", theme::SUCCESS, Icon::Check),
            Some(InputStatus::Skipped) => ("Question skipped", theme::TEXT_MUTED, Icon::Cross),
            Some(InputStatus::Closed) => ("Question closed", theme::TEXT_MUTED, Icon::Cross),
            Some(InputStatus::Unconfirmed) => {
                ("Answer delivery unconfirmed", theme::WARNING, Icon::Alert)
            }
        };
        let summary = request
            .payload
            .as_ref()
            .and_then(|payload| payload.pointer("/questions/0/prompt"))
            .and_then(Value::as_str);
        ui.horizontal_wrapped(|ui| {
            widgets::icon(ui, icon, widgets::ICON_INLINE, color);
            ui.label(RichText::new(label).font(theme::medium(12.5)).color(color));
            if let Some(prompt) = summary {
                widgets::truncated(
                    ui,
                    RichText::new(prompt)
                        .font(theme::body(12.5))
                        .color(theme::TEXT_MUTED),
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
                    false,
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
            ui.horizontal_wrapped(|ui| {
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
        widgets::icon(ui, Icon::Shield, widgets::ICON_INLINE, theme::TEXT_MUTED);
        ui.label(RichText::new(label).font(theme::medium(12.5)).color(color));
        widgets::icon(ui, icon, widgets::ICON_INDICATOR, color);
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
        RunStatus::Interrupted => (
            theme::TEXT_FAINT,
            run.error.as_deref().unwrap_or("Stopped").to_owned(),
        ),
        _ => (theme::TEXT_FAINT, "Cancelled".to_owned()),
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let icon = if run.status == RunStatus::Failed {
            Icon::Alert
        } else {
            Icon::Stop
        };
        widgets::icon(ui, icon, widgets::ICON_INLINE, color);
        ui.add(Label::new(RichText::new(text).font(theme::body(12.5)).color(color)).wrap());
    });
}

fn show_working(
    ui: &mut Ui,
    run: &Run,
    waiting: Option<&ProviderRequestKind>,
    has_activity: bool,
    now: DateTime<Utc>,
) {
    let elapsed = (now - run.created_at).num_milliseconds();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if let Some(kind) = waiting {
            let (text, color) = if *kind == ProviderRequestKind::UserInput {
                ("Waiting for your answer", theme::TEXT_MUTED)
            } else {
                ("Waiting for your approval", theme::WARNING)
            };
            widgets::status_dot(ui, color, *kind != ProviderRequestKind::UserInput);
            ui.label(RichText::new(text).font(theme::medium(13.0)).color(color));
        } else {
            ui.add(egui::Spinner::new().size(13.0).color(theme::ACCENT));
            let label = match run.status {
                RunStatus::Interrupting => "Stopping",
                RunStatus::Queued => "Waiting to start",
                RunStatus::Steering => "Delivering follow-up",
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
        if waiting != Some(&ProviderRequestKind::UserInput) {
            ui.label(
                RichText::new(format_elapsed(elapsed))
                    .font(theme::mono(11.5))
                    .color(theme::TEXT_FAINT),
            );
        }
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
    widgets::icon(ui, icon, widgets::ICON_INLINE, color);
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
    ui.vertical_centered(|ui| {
        widgets::truncated(
            ui,
            RichText::new(text)
                .font(theme::body(12.0))
                .color(theme::TEXT_MUTED),
        )
        .on_hover_text(text);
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
    for block in diff_content(payload) {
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

fn diff_content(payload: &Value) -> impl Iterator<Item = &Value> {
    payload
        .get("content")
        .or_else(|| payload.pointer("/toolCall/content"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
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
