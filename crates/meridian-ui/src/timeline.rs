//! Thread timeline: messages, reasoning, tool activity, plans, approvals, and
//! run outcomes, ordered as they happened.

use crate::client::ClientCommand;
use crate::file_inspector::{FileSelection, tool_paths};
use crate::plan_dock;
use crate::preview::{Preview, PreviewJobs};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon, PixelLoader};
use chrono::{DateTime, Utc};
use egui::{
    Align, CornerRadius, Frame, Label, Layout, Margin, Rect, RichText, Sense, Stroke, Ui, Vec2,
    pos2, vec2,
};
use egui_commonmark::CommonMarkCache;
use meridian_core::domain::{
    Checkpoint, CheckpointStatus, Message, PermissionDecision, ProviderRequestKind, Run, RunStatus,
    RuntimeRequest, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::user_input::InputStatus;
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
    pub preview: &'a mut Option<Preview>,
    pub preview_jobs: &'a PreviewJobs,
    /// Set when a row or link asks the file inspector to open a file.
    pub file_selection: &'a mut Option<FileSelection>,
    pub now: DateTime<Utc>,
    pub motion: theme::Motion,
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

    fn on_rail(&self) -> bool {
        matches!(self, Self::Item(item) if matches!(
            item.kind,
            TurnItemKind::ToolCall | TurnItemKind::CommandOutput | TurnItemKind::Reasoning
        ))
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

/// Tool calls, reasoning and live status share one vertical rail: their
/// icons sit in a single column joined by a hairline, the meridian of a run.
const RAIL_X: f32 = 12.0;
const RAIL_TEXT: f32 = 32.0;
const RAIL_ROW: f32 = 32.0;
/// Visible gaps between entries. Rail rows abut: each 32pt row already
/// carries its own padding around its 14pt icon and one line of text.
const RAIL_GAP: f32 = 0.0;
/// Between assistant text and the activity it narrates.
const CONTINUATION_GAP: f32 = 12.0;
const BLOCK_GAP: f32 = 26.0;
/// Space above and below an expanded row's details.
const DETAILS_PAD: f32 = 4.0;

/// Leaves exactly `gap` between the last allocation and the next one. egui
/// already put the item spacing after the last allocation, so take it back.
fn gap(ui: &mut Ui, gap: f32) {
    ui.add_space(gap - ui.spacing().item_spacing.y);
}

pub fn show(ui: &mut Ui, state: &ThreadState, cx: &mut TimelineContext<'_>) {
    let pinned = plan_dock::visible_plan_id(state, cx.now);
    let entries = entries(state)
        .into_iter()
        .filter(|entry| !matches!(entry, Entry::Item(item) if pinned.as_ref() == Some(&item.id)))
        .collect::<Vec<_>>();
    let mut rail = None;
    for (index, entry) in entries.iter().enumerate() {
        if index > 0 {
            let text_before = matches!(
                entries.get(index - 1),
                Some(Entry::Item(item)) if item.kind == TurnItemKind::AssistantMessage
            );
            let text_after = matches!(
                entry,
                Entry::Item(item) if item.kind == TurnItemKind::AssistantMessage
            );
            let continues_response =
                (text_before && entry.on_rail()) || (rail.is_some() && text_after);
            let space = if rail.is_some() && entry.on_rail() {
                RAIL_GAP
            } else if continues_response {
                CONTINUATION_GAP
            } else {
                BLOCK_GAP
            };
            gap(ui, space);
        }
        let node = match entry {
            Entry::Item(item) => show_item(ui, item, state, cx),
            Entry::Request(request) => {
                show_request(ui, request, cx);
                None
            }
            Entry::Outcome(run) => {
                show_outcome(ui, run);
                None
            }
            Entry::Checkpoint(checkpoint) => {
                show_checkpoint(ui, checkpoint, cx);
                None
            }
        };
        rail = connect(ui, rail, node);
    }
    if let Some(run) = state.active_run().filter(|run| {
        run.status != RunStatus::Queued
            || !state
                .thread
                .as_ref()
                .is_some_and(|thread| thread.queue_paused)
    }) {
        if !entries.is_empty() {
            let text_before = matches!(
                entries.last(),
                Some(Entry::Item(item)) if item.kind == TurnItemKind::AssistantMessage
            );
            let space = if rail.is_some() {
                RAIL_GAP
            } else if text_before {
                CONTINUATION_GAP
            } else {
                BLOCK_GAP
            };
            gap(ui, space);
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
        let node = show_working(ui, run, waiting, has_activity, cx.now, cx.motion);
        connect(ui, rail, Some(node));
    }
}

/// Joins two consecutive rail nodes with a hairline.
fn connect(ui: &Ui, previous: Option<Rect>, node: Option<Rect>) -> Option<Rect> {
    if let (Some(previous), Some(node)) = (previous, node) {
        ui.painter().vline(
            node.center().x,
            (previous.bottom() + 5.0)..=(node.top() - 5.0),
            Stroke::new(1.0, theme::border_strong()),
        );
    }
    node
}

/// Allocates one rail row and returns its rect and the icon slot on the rail.
fn rail_row(ui: &mut Ui, sense: Sense) -> (Rect, Rect, egui::Response) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), RAIL_ROW), sense);
    let node = Rect::from_center_size(
        pos2(rect.left() + RAIL_X, rect.center().y),
        Vec2::splat(widgets::ICON_INLINE),
    );
    (rect, node, response)
}

/// Lays out a row's label or trailing meta inside the rect `rail_row` already
/// allocated. A scope would move the parent's cursor to where its contents
/// end, so each row's height would follow its label, caret or meta instead
/// of `RAIL_ROW`.
/// Returns the rect the contents used.
fn row_content(ui: &mut Ui, rect: Rect, layout: Layout, add: impl FnOnce(&mut Ui)) -> Rect {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("row_content")
            .max_rect(rect)
            .layout(layout),
    );
    add(&mut child);
    child.min_rect()
}

/// Hover fill and focus ring for an interactive rail row.
fn rail_hover(ui: &Ui, rect: Rect, response: &egui::Response, active: bool) {
    let hover = widgets::ease(
        ui,
        response.id.with("hover"),
        active && (response.hovered() || response.has_focus()),
    );
    ui.painter().rect_filled(
        rect,
        theme::RADIUS,
        egui::Color32::TRANSPARENT.lerp_to_gamma(theme::surface(), hover),
    );
    if active && response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            theme::RADIUS,
            Stroke::new(1.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    if active && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

fn caret(open: bool) -> Icon {
    if open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    }
}

/// Content indented to the rail's text column, below an expanded row, with
/// `DETAILS_PAD` above and below it.
fn rail_details<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    gap(ui, DETAILS_PAD);
    let inner = ui
        .horizontal_top(|ui| {
            ui.add_space(RAIL_TEXT);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                add(ui)
            })
            .inner
        })
        .inner;
    ui.add_space(DETAILS_PAD);
    inner
}

fn reasoning(ui: &mut Ui, item: &TurnItem, cx: &mut TimelineContext<'_>) -> Rect {
    let id = item.id.to_string();
    let open = cx.is_open(&id, false);
    let streaming = item.status == TurnItemStatus::Streaming;
    let has_text = item
        .text
        .as_deref()
        .is_some_and(|text| !text.trim().is_empty());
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
    let (rect, node, response) = rail_row(
        ui,
        if has_text {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    rail_hover(ui, rect, &response, has_text);
    widgets::paint_icon(ui, node, Icon::Brain, theme::text_faint());
    row_content(
        ui,
        Rect::from_min_max(pos2(rect.left() + RAIL_TEXT, rect.top()), rect.max),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if streaming {
                let clock =
                    widgets::live_clock(ui, egui::Id::unique(("thinking", &item.id)), cx.motion);
                widgets::shimmer_text(ui, &label, theme::medium(13.0), theme::text_faint(), clock);
            } else {
                ui.label(
                    RichText::new(&label)
                        .font(theme::medium(13.0))
                        .color(theme::text_muted()),
                );
            }
            if has_text {
                widgets::icon(
                    ui,
                    caret(open),
                    widgets::ICON_INDICATOR,
                    theme::text_faint(),
                );
            }
        },
    );
    if has_text && response.clicked() {
        cx.toggle(&id);
    }
    if open && let Some(text) = item.text.as_deref() {
        rail_details(ui, |ui| {
            // Thoughts sit a step quieter than replies: muted text, with bold
            // summary titles raised to the normal text color.
            let style = ui.style_mut();
            style
                .text_styles
                .insert(egui::TextStyle::Body, theme::body(13.0));
            style.visuals.widgets.noninteractive.fg_stroke.color = theme::text_muted();
            style.visuals.widgets.active.fg_stroke.color = theme::text();
            crate::markdown::show(ui, cx.markdown, &item.id, text);
        });
    }
    node
}

struct ToolSummary {
    verb: Option<&'static str>,
    target: String,
    mono: bool,
}

/// Phrases a tool call as a verb and its target: "Ran cargo test".
fn tool_summary(item: &TurnItem, kind: &str, title: &str) -> ToolSummary {
    let live = matches!(item.status, TurnItemStatus::Streaming);
    let verb = |done, running| Some(if live { running } else { done });
    let pathlike = !title.contains(char::is_whitespace) && title.contains(['.', '/']);
    let first = title
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let phrased = matches!(
        first.as_str(),
        "read"
            | "reading"
            | "edit"
            | "editing"
            | "write"
            | "writing"
            | "search"
            | "searching"
            | "grep"
            | "find"
            | "fetch"
            | "fetching"
            | "delete"
            | "move"
            | "list"
            | "view"
            | "open"
            | "create"
            | "update"
            | "apply"
            | "glob"
    );
    let verb = match kind {
        "execute" => verb("Ran", "Running"),
        _ if phrased => None,
        "read" => verb("Read", "Reading"),
        "edit" => verb("Edited", "Editing"),
        "delete" => verb("Deleted", "Deleting"),
        "move" => verb("Moved", "Moving"),
        "search" => verb("Searched", "Searching"),
        "fetch" => verb("Fetched", "Fetching"),
        _ => None,
    };
    ToolSummary {
        verb,
        target: title.to_owned(),
        mono: kind == "execute" || item.kind == TurnItemKind::CommandOutput || pathlike,
    }
}

fn tool_call(ui: &mut Ui, item: &TurnItem, cx: &mut TimelineContext<'_>) -> Rect {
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
    let category = match (kind, &item.kind) {
        ("execute", _) => "Command",
        ("edit" | "delete" | "move", _) => "File changes",
        ("read", _) => "Read files",
        ("search", _) => "Search",
        ("fetch", _) => "Fetch",
        (_, TurnItemKind::CommandOutput) => "Command output",
        _ => "Tool call",
    };
    let status = match item.status {
        TurnItemStatus::Pending => Some(("Queued", theme::text_faint())),
        TurnItemStatus::Failed => Some(("Failed", theme::danger())),
        TurnItemStatus::Cancelled => Some(("Skipped", theme::text_faint())),
        TurnItemStatus::Streaming | TurnItemStatus::Completed => None,
    };

    // A read that names one file opens it in the inspector; there is nothing
    // to expand inline that the file view does not show better.
    let read_target = (kind == "read")
        .then(|| tool_paths(payload))
        .and_then(|paths| (paths.len() == 1).then(|| paths.into_iter().next().unwrap()));
    let clickable = can_expand || read_target.is_some();
    let (rect, node, response) = rail_row(
        ui,
        if clickable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if can_expand {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("{category}: {title}"),
            )
        });
    } else if let Some((path, _)) = &read_target {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("View file: {path}"),
            )
        });
    }
    rail_hover(ui, rect, &response, can_expand);
    match item.status {
        TurnItemStatus::Streaming => widgets::paint_spinner(ui, node.shrink(0.5), theme::accent()),
        TurnItemStatus::Failed => widgets::paint_icon(ui, node, tool_icon(kind), theme::danger()),
        _ => widgets::paint_icon(ui, node, tool_icon(kind), theme::text_faint()),
    }
    let meta = row_content(
        ui,
        rect.shrink2(vec2(10.0, 0.0)),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if can_expand {
                widgets::icon(
                    ui,
                    caret(open),
                    widgets::ICON_INDICATOR,
                    theme::text_faint(),
                );
            }
            if let Some((label, color)) = status {
                ui.label(RichText::new(label).font(theme::medium(12.0)).color(color));
            }
            if let Some(millis) = payload["durationMs"].as_i64() {
                ui.label(
                    RichText::new(widgets::duration_label(millis))
                        .font(theme::mono(11.5))
                        .color(theme::text_faint()),
                );
            }
        },
    );
    let summary = tool_summary(item, kind, &title);
    let mut x = rect.left() + RAIL_TEXT;
    let right = meta.left() - 12.0;
    let painter = ui.painter().with_clip_rect(rect);
    // A mono target sits on the verb's baseline, not centered in its own box.
    let mut baseline = None;
    if let Some(verb) = summary.verb {
        let galley = widgets::single_line(
            ui,
            verb,
            theme::medium(13.0),
            theme::text_muted(),
            (right - x).max(0.0),
        );
        let width = galley.size().x;
        let top = rect.center().y - galley.size().y / 2.0;
        baseline = Some(top + first_baseline(&galley));
        painter.galley(pos2(x, top), galley, theme::text_muted());
        x += width + 6.0;
    }
    let font = if summary.mono {
        theme::mono(12.5)
    } else {
        theme::body(13.0)
    };
    let galley = widgets::single_line(
        ui,
        &summary.target,
        font,
        theme::text(),
        (right - x).max(0.0),
    );
    let top = baseline.map_or(rect.center().y - galley.size().y / 2.0, |baseline| {
        baseline - first_baseline(&galley)
    });
    let elided = galley.elided;
    painter.galley(pos2(x, top), galley, theme::text());
    let response = response.on_hover_text(&title);
    if response.clicked() {
        if let Some((path, line)) = read_target {
            *cx.file_selection = Some(FileSelection::file(&path, line));
        } else if can_expand {
            cx.toggle(&id);
        }
    }
    if open {
        let exit_code = payload["exitCode"].as_i64();
        let cwd = payload["cwd"].as_str();
        let has_meta = kind == "execute" && (exit_code.is_some() || cwd.is_some());
        // The details repeat the command when the row had to cut it short,
        // or when it is all there is to show.
        let command = command.filter(|_| elided || !(has_meta || has_diffs || output.is_some()));
        rail_details(ui, |ui| {
            // Lines here take their text height, not a button's.
            ui.spacing_mut().interact_size.y = 0.0;
            ui.spacing_mut().item_spacing.y = 8.0;
            if has_meta {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if let Some(code) = exit_code {
                        ui.label(
                            RichText::new(format!("Exit code {code}"))
                                .font(theme::mono(11.5))
                                .color(if code == 0 {
                                    theme::text_faint()
                                } else {
                                    theme::danger()
                                }),
                        );
                    }
                    if let Some(cwd) = cwd {
                        widgets::truncated(
                            ui,
                            RichText::new(cwd)
                                .font(theme::mono(11.5))
                                .color(theme::text_faint()),
                        )
                        .on_hover_text(cwd);
                    }
                });
            }
            if let Some(command) = command {
                code_block(ui, &format!("{id}:command"), command, 100.0, false);
            }
            if has_diffs {
                for diff in file_diffs(payload) {
                    diff_view(ui, &diff, MAX_DIFF_LINES, Some(&id), cx.file_selection);
                }
            }
            if let Some(output) = output {
                ui.label(
                    RichText::new("Output")
                        .font(theme::medium(12.0))
                        .color(theme::text_faint()),
                );
                gap(ui, 4.0);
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
    node
}

fn show_item(
    ui: &mut Ui,
    item: &TurnItem,
    state: &ThreadState,
    cx: &mut TimelineContext<'_>,
) -> Option<Rect> {
    let text = item.text.as_deref().unwrap_or("");
    match item.kind {
        TurnItemKind::Reasoning => return Some(reasoning(ui, item, cx)),
        TurnItemKind::ToolCall | TurnItemKind::CommandOutput => {
            return Some(tool_call(ui, item, cx));
        }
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
            ui.with_layout(Layout::top_down(Align::Max), |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                if let Some(preview) = user_message(ui, text, message, cx.preview_jobs) {
                    *cx.preview = Some(preview);
                }
                if !text.is_empty() {
                    copy_message(ui, item, text, "Copy message");
                }
            });
        }
        TurnItemKind::AssistantMessage => {
            if text.is_empty() && item.status == TurnItemStatus::Streaming {
                ui.label(RichText::new("…").color(theme::text_muted()));
            } else {
                crate::markdown::show(ui, cx.markdown, &item.id, text);
            }
            let run_settled = item.run_id.as_ref().is_none_or(|run_id| {
                state
                    .runs
                    .iter()
                    .find(|run| &run.id == run_id)
                    .is_none_or(|run| !run.status.is_active())
            });
            if !text.is_empty() && item.status != TurnItemStatus::Streaming && run_settled {
                ui.horizontal(|ui| {
                    let copy = copy_message(ui, item, text, "Copy response");
                    if item.status == TurnItemStatus::Completed && ui.is_rect_visible(copy.rect) {
                        show_response_rate(ui, state, item, text);
                    }
                });
            }
        }
        TurnItemKind::Plan => plan(ui, item),
        TurnItemKind::ProposedPlan => card(ui, theme::border(), |ui| {
            header(ui, Icon::List, theme::text_muted(), "Proposed plan");
            ui.add_space(6.0);
            crate::markdown::show(ui, cx.markdown, &item.id, text);
            if !text.is_empty() {
                copy_message(ui, item, text, "Copy plan");
            }
        }),
        TurnItemKind::Error => card(ui, theme::danger().gamma_multiply(0.38), |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                widgets::icon(ui, Icon::Alert, widgets::ICON_LABEL, theme::danger());
                ui.add(
                    Label::new(
                        RichText::new(text)
                            .font(theme::body(13.5))
                            .color(theme::text()),
                    )
                    .wrap(),
                );
            });
        }),
        TurnItemKind::Notification
        | TurnItemKind::UserInputRequest
        | TurnItemKind::PermissionRequest => {
            notice(ui, item.title.as_deref().unwrap_or(text));
        }
    }
    None
}

fn copy_message(ui: &mut Ui, item: &TurnItem, text: &str, label: &str) -> egui::Response {
    let id = ui.make_persistent_id((&item.id, "copied"));
    widgets::copy_button(ui, id, 24.0, text, label, "Copied")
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
            .color(theme::text_muted()),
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

fn user_message(
    ui: &mut Ui,
    text: &str,
    message: Option<&Message>,
    jobs: &PreviewJobs,
) -> Option<Preview> {
    let max_width = ((ui.available_width() * 0.78).min(620.0) - 30.0).max(0.0);
    let message = message.filter(|message| !message.attachments.is_empty());
    let galley = (!text.is_empty()).then(|| {
        ui.painter().layout(
            text.to_owned(),
            theme::body(14.0),
            theme::text_strong(),
            max_width,
        )
    });
    let tiles = message.map(|message| jobs.sent_row_width(ui, message, max_width));
    if galley.is_none() && tiles.is_none() {
        return None;
    }
    let width = galley
        .as_ref()
        .map_or(0.0, |galley| galley.size().x)
        .max(tiles.unwrap_or(0.0));
    let frame = Frame::new()
        .fill(theme::surface_hover())
        .corner_radius(CornerRadius {
            nw: 16,
            ne: 16,
            sw: 16,
            se: 6,
        })
        .inner_margin(Margin::symmetric(14, 10));
    ui.allocate_ui_with_layout(
        vec2(width + frame.total_margin().sum().x, 0.0),
        Layout::top_down(Align::Min),
        |ui| {
            frame
                .show(ui, |ui| {
                    ui.set_width(width);
                    if let Some(galley) = galley {
                        ui.add(Label::new(galley));
                    }
                    let mut preview = None;
                    if let Some(message) = message {
                        if !text.is_empty() {
                            ui.add_space(4.0);
                        }
                        widgets::attachment_row(ui, |ui| {
                            for index in 0..message.attachments.len() {
                                if jobs.sent_tile(ui, message, index).clicked() {
                                    preview = Some(Preview::sent(message, index));
                                }
                            }
                        });
                    }
                    preview
                })
                .inner
        },
    )
    .inner
}

fn tool_title(item: &TurnItem, kind: &str) -> String {
    let title = item.title.as_deref().unwrap_or("Tool call");
    if kind == "execute" {
        // Some agents title commands "Ran gh"; the row supplies its own verb.
        let command = display_command(title);
        ["Ran ", "Running "]
            .iter()
            .find_map(|verb| command.strip_prefix(verb))
            .map_or(command.clone(), |rest| rest.trim_start().to_owned())
    } else {
        title.to_owned()
    }
}

/// Distance from a galley's top to its first line's baseline.
fn first_baseline(galley: &egui::Galley) -> f32 {
    galley
        .rows
        .first()
        .and_then(|row| Some(row.pos.y + row.row.glyphs.first()?.pos.y))
        .unwrap_or(galley.size().y / 2.0)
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
        .fill(theme::code())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt(("code", id))
                .auto_shrink([false, true])
                .max_height(max_height)
                .stick_to_bottom(follow_tail)
                .show(ui, |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(text)
                                .font(theme::mono(12.0))
                                .color(theme::text_muted()),
                        )
                        .wrap(),
                    );
                });
        });
}

fn diff_view(
    ui: &mut Ui,
    diff: &FileDiff,
    max_lines: usize,
    source: Option<&str>,
    file_selection: &mut Option<FileSelection>,
) {
    let (added, removed) = diff_stats(std::slice::from_ref(diff));
    diff_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        let sense = if source.is_some() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), sense);
        if let Some(source) = source {
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    ui.is_enabled(),
                    format!("View diff: {}", diff.path),
                )
            });
            if response.clicked() {
                *file_selection = Some(FileSelection::diff(&diff.path, source));
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                ui.painter().rect_filled(
                    rect,
                    CornerRadius {
                        nw: theme::RADIUS,
                        ne: theme::RADIUS,
                        sw: 0,
                        se: 0,
                    },
                    theme::surface_hover().gamma_multiply(0.4),
                );
            }
        }
        file_heading(
            ui,
            rect.shrink2(vec2(12.0, 0.0)),
            &diff.path,
            added,
            removed,
        );
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0, theme::border()),
        );
        diff_lines(
            ui,
            &diff.lines,
            max_lines,
            widgets::code_language(&diff.path),
        );
    });
}

fn diff_frame() -> Frame {
    Frame::new()
        .fill(theme::code())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS))
}

/// A file path with its line counts: the directory quiet, the name bright.
fn file_heading(ui: &Ui, rect: Rect, path: &str, added: usize, removed: usize) {
    let painter = ui.painter().with_clip_rect(rect);
    let mut right = rect.right();
    let counts = [
        (removed, format!("−{removed}"), theme::diff_del()),
        (added, format!("+{added}"), theme::diff_add()),
    ];
    for (_, text, color) in counts.into_iter().filter(|(count, ..)| *count > 0) {
        let galley = painter.layout_no_wrap(text, theme::mono(11.5), color);
        right -= galley.size().x;
        painter.galley(
            pos2(right, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        right -= 8.0;
    }
    widgets::paint_icon(
        ui,
        Rect::from_center_size(
            pos2(rect.left() + widgets::ICON_INLINE / 2.0, rect.center().y),
            Vec2::splat(widgets::ICON_INLINE),
        ),
        Icon::File,
        theme::text_faint(),
    );
    let (dir, name) = match path.rfind('/') {
        Some(index) => path.split_at(index + 1),
        None => ("", path),
    };
    let mut job = egui::text::LayoutJob::default();
    job.append(
        dir,
        0.0,
        egui::TextFormat::simple(theme::mono(12.0), theme::text_faint()),
    );
    job.append(
        name,
        0.0,
        egui::TextFormat::simple(theme::mono(12.0), theme::text()),
    );
    let left = rect.left() + widgets::ICON_INLINE + 8.0;
    job.wrap.max_width = (right - 12.0 - left).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = painter.layout_job(job);
    painter.galley(
        pos2(left, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::text(),
    );
}

fn diff_lines(ui: &mut Ui, lines: &[DiffLine], max_lines: usize, language: Option<&str>) {
    ui.add_space(6.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.spacing_mut().interact_size.y = 0.0;
    for line in lines.iter().take(max_lines) {
        let (fg, bg, sign, language) = match line.kind {
            DiffLineKind::Add => (theme::diff_add(), theme::diff_add_bg(), "+", language),
            DiffLineKind::Remove => (theme::diff_del(), theme::diff_del_bg(), "−", language),
            DiffLineKind::Hunk => (theme::text_faint(), theme::code(), "", None),
            DiffLineKind::Note => (theme::text_faint(), theme::code(), "", None),
            DiffLineKind::Context => (theme::text_muted(), theme::code(), " ", language),
        };
        let font = theme::mono(12.0);
        let mut job = egui::text::LayoutJob::default();
        job.append(
            &format!("{sign} "),
            0.0,
            egui::TextFormat::simple(font.clone(), fg),
        );
        let code = widgets::code_job(ui, &line.text, language, font, fg);
        for section in code.sections {
            let range = section.byte_range.start.0..section.byte_range.end.0;
            job.append(&code.text[range], section.leading_space, section.format);
        }
        // Reserve the background slot so the label can stay selectable text.
        let background = ui.painter().add(egui::Shape::Noop);
        let row = ui
            .horizontal(|ui| {
                ui.add_space(12.0);
                ui.add(Label::new(job).wrap());
            })
            .response
            .rect;
        if bg != theme::code() {
            ui.painter().set(
                background,
                egui::Shape::rect_filled(
                    Rect::from_x_y_ranges(ui.max_rect().x_range(), row.y_range()),
                    CornerRadius::ZERO,
                    bg,
                ),
            );
        }
    }
    if lines.len() > max_lines {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new(format!("{} more lines", lines.len() - max_lines))
                    .font(theme::body(12.0))
                    .color(theme::text_faint()),
            );
        });
    }
    ui.add_space(6.0);
}

fn plan(ui: &mut Ui, item: &TurnItem) {
    let payload = item.payload.as_ref().unwrap_or(&Value::Null);
    let entries = payload
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    card(ui, theme::border(), |ui| {
        let done = entries
            .iter()
            .filter(|entry| entry.get("status").and_then(Value::as_str) == Some("completed"))
            .count();
        ui.horizontal(|ui| {
            header(ui, Icon::List, theme::text_muted(), "Plan");
            if !entries.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{done} of {}", entries.len()))
                            .font(theme::mono(11.5))
                            .color(theme::text_faint()),
                    );
                });
            }
        });
        if let Some(explanation) = payload.get("explanation").and_then(Value::as_str) {
            ui.add(
                Label::new(
                    RichText::new(explanation)
                        .font(theme::body(13.0))
                        .color(theme::text_muted()),
                )
                .wrap(),
            );
        }
        ui.add_space(4.0);
        if entries.is_empty() {
            ui.label(item.text.as_deref().unwrap_or(""));
        }
        ui.spacing_mut().item_spacing.y = 6.0;
        for entry in &entries {
            let content = entry.get("content").and_then(Value::as_str).unwrap_or("");
            let status = entry
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending");
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (rect, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
                let center = rect.center();
                match status {
                    "completed" => {
                        ui.painter().circle_filled(center, 7.0, theme::text_faint());
                        widgets::paint_icon(
                            ui,
                            Rect::from_center_size(center, Vec2::splat(10.0)),
                            Icon::Check,
                            theme::surface(),
                        );
                    }
                    "in_progress" => {
                        ui.painter().circle_stroke(
                            center,
                            6.5,
                            Stroke::new(1.5_f32, theme::accent()),
                        );
                        ui.painter().circle_filled(center, 2.5, theme::accent());
                    }
                    _ => {
                        ui.painter().circle_stroke(
                            center,
                            6.5,
                            Stroke::new(1.25_f32, theme::border_strong()),
                        );
                    }
                }
                let text = RichText::new(content).font(theme::body(13.5));
                let text = match status {
                    "completed" => text.color(theme::text_faint()).strikethrough(),
                    "in_progress" => text.color(theme::text_strong()),
                    _ => text.color(theme::text_muted()),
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
    diff_frame().fill(theme::surface()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &title));
        let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
        ui.painter().rect_filled(
            rect,
            theme::RADIUS,
            egui::Color32::TRANSPARENT.lerp_to_gamma(theme::raised(), hover),
        );
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(vec2(12.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if failed {
                    widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::warning());
                } else {
                    widgets::icon(ui, Icon::Pencil, widgets::ICON_INLINE, theme::text_muted());
                }
                ui.label(
                    RichText::new(&title)
                        .font(theme::medium(13.0))
                        .color(theme::text_strong()),
                );
                if !failed {
                    let added = checkpoint.added_lines();
                    let removed = checkpoint.removed_lines();
                    if added > 0 || removed > 0 {
                        ui.label(
                            RichText::new(format!("+{added}"))
                                .font(theme::mono(12.0))
                                .color(theme::diff_add()),
                        );
                        ui.label(
                            RichText::new(format!("−{removed}"))
                                .font(theme::mono(12.0))
                                .color(theme::diff_del()),
                        );
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    widgets::icon(
                        ui,
                        caret(open),
                        widgets::ICON_INDICATOR,
                        theme::text_faint(),
                    );
                });
            },
        );
        if response.clicked() {
            cx.toggle(&id);
        }
        if !open {
            return;
        }
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0, theme::border()),
        );
        if failed {
            Frame::new()
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(checkpoint.error.as_deref().unwrap_or(
                                "Meridian could not capture file changes for this turn.",
                            ))
                            .font(theme::body(13.0))
                            .color(theme::danger()),
                        )
                        .wrap(),
                    );
                });
            return;
        }
        if !checkpoint.files.is_empty() {
            ui.add_space(4.0);
            for file in checkpoint.files.iter().take(12) {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
                file_heading(
                    ui,
                    rect.shrink2(vec2(12.0, 0.0)),
                    &file.path,
                    file.added_lines as usize,
                    file.removed_lines as usize,
                );
            }
            if checkpoint.files.len() > 12 {
                ui.horizontal(|ui| {
                    ui.add_space(12.0 + widgets::ICON_INLINE + 8.0);
                    ui.label(
                        RichText::new(format!("{} more files", checkpoint.files.len() - 12))
                            .font(theme::body(12.0))
                            .color(theme::text_faint()),
                    );
                });
            }
            ui.add_space(4.0);
        }
        let diff = checkpoint_diff(checkpoint);
        if !diff.is_empty() {
            let rule = ui.available_rect_before_wrap();
            ui.painter().hline(
                rule.x_range(),
                rule.top() + 0.5,
                Stroke::new(1.0, theme::border()),
            );
            let lines = parse_unified(diff, false);
            if lines.is_empty() {
                Frame::new()
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(diff)
                                .font(theme::mono(12.0))
                                .color(theme::text_muted()),
                        );
                    });
            } else {
                diff_lines(ui, &lines, MAX_DIFF_LINES, None);
            }
        }
    });
}

fn show_request(ui: &mut Ui, request: &RuntimeRequest, cx: &mut TimelineContext<'_>) {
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
    let payload = request.payload.as_ref().unwrap_or(&Value::Null);
    card(ui, theme::warning().gamma_multiply(0.38), |ui| {
        ui.horizontal(|ui| {
            header(ui, Icon::ShieldCheck, theme::warning(), "Approval needed");
            ui.label(
                RichText::new(request_kind_label(&request.kind))
                    .font(theme::body(12.5))
                    .color(theme::text_faint()),
            );
        });
        ui.add_space(10.0);
        if request.kind == ProviderRequestKind::Command {
            code_block(
                ui,
                &request.id.to_string(),
                &display_command(&request.prompt),
                160.0,
                false,
            );
        } else {
            ui.add(
                Label::new(
                    RichText::new(&request.prompt)
                        .font(theme::body(14.0))
                        .color(theme::text_strong()),
                )
                .wrap(),
            );
        }
        let diffs = file_diffs(payload);
        for diff in &diffs {
            ui.add_space(8.0);
            diff_view(ui, diff, APPROVAL_DIFF_LINES, None, cx.file_selection);
        }
        ui.add_space(14.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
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
                && widgets::button(ui, ButtonKind::Ghost, None, "Always allow").clicked()
            {
                decide(PermissionDecision::AcceptAlways);
            }
            if widgets::button(ui, ButtonKind::Danger, None, "Decline").clicked() {
                decide(PermissionDecision::Decline);
            }
        });
    });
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
            theme::danger(),
            run.error.as_deref().map_or_else(
                || "Run failed".to_owned(),
                |error| format!("Run failed: {error}"),
            ),
        ),
        RunStatus::Interrupted => (
            theme::text_faint(),
            run.error.as_deref().unwrap_or("Stopped").to_owned(),
        ),
        _ => (theme::text_faint(), "Cancelled".to_owned()),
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
    motion: theme::Motion,
) -> Rect {
    let elapsed = (now - run.created_at).num_milliseconds();
    let (rect, node, _) = rail_row(ui, Sense::hover());
    row_content(
        ui,
        Rect::from_min_max(pos2(rect.left() + RAIL_TEXT, rect.top()), rect.max),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let font = theme::medium(13.0);
            let (text, lead) = if let Some(kind) = waiting {
                let (text, color) = if *kind == ProviderRequestKind::UserInput {
                    ("Waiting for your answer", theme::text_muted())
                } else {
                    ("Waiting for your approval", theme::warning())
                };
                let dot = ui.painter();
                dot.circle_filled(node.center(), 3.5, color);
                let lead = ui.label(RichText::new(text).font(font.clone()).color(color));
                (text, lead.rect)
            } else {
                let clock = widgets::live_clock(ui, egui::Id::unique(("working", &run.id)), motion);
                widgets::paint_pixel_loader(
                    ui,
                    node.center(),
                    PixelLoader::Drive,
                    theme::text_strong(),
                    clock,
                );
                let label = match run.status {
                    RunStatus::Interrupting => "Stopping",
                    RunStatus::Queued => "Waiting to start",
                    RunStatus::Steering => "Delivering follow-up",
                    _ if run.started_at.is_none() => "Starting agent",
                    _ if !has_activity => "Waiting for agent response",
                    _ => "Working",
                };
                let lead =
                    widgets::shimmer_text(ui, label, font.clone(), theme::text_muted(), clock);
                (label, lead.rect)
            };
            if waiting != Some(&ProviderRequestKind::UserInput) {
                // The mono timer sits on the label's baseline.
                let timer = ui.painter().layout_no_wrap(
                    format_elapsed(elapsed),
                    theme::mono(12.0),
                    theme::text_muted(),
                );
                let (slot, response) = ui.allocate_exact_size(timer.size(), Sense::hover());
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Label, true, timer.text())
                });
                let baseline = lead.top()
                    + first_baseline(&ui.painter().layout_no_wrap(
                        text.to_owned(),
                        font,
                        theme::text_muted(),
                    ));
                ui.painter().galley(
                    pos2(slot.left(), baseline - first_baseline(&timer)),
                    timer,
                    theme::text_muted(),
                );
                if ui.is_rect_visible(rect) {
                    // Wake for the next tenth even when nothing else is moving.
                    let next_tenth = 100 - elapsed.rem_euclid(100);
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(next_tenth as u64));
                }
            }
        },
    );
    node
}

/// Tenths of a second, with minutes past the first: `9.4s`, `1m 5.3s`.
fn format_elapsed(millis: i64) -> String {
    let tenths = millis.max(0) / 100;
    if tenths < 600 {
        format!("{}.{}s", tenths / 10, tenths % 10)
    } else {
        let rest = tenths % 600;
        format!("{}m {}.{}s", tenths / 600, rest / 10, rest % 10)
    }
}

fn header(ui: &mut Ui, icon: Icon, color: egui::Color32, title: &str) {
    ui.spacing_mut().item_spacing.x = 8.0;
    widgets::icon(ui, icon, widgets::ICON_INLINE, color);
    ui.label(
        RichText::new(title)
            .font(theme::medium(13.5))
            .color(theme::text_strong()),
    );
}

fn card(ui: &mut Ui, border: egui::Color32, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::same(16))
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
                .color(theme::text_muted()),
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
    Note,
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
    fn elapsed_time_counts_in_tenths_like_the_loading_state() {
        assert_eq!(format_elapsed(-250), "0.0s");
        assert_eq!(format_elapsed(99), "0.0s");
        assert_eq!(format_elapsed(2_450), "2.4s");
        assert_eq!(format_elapsed(59_999), "59.9s");
        assert_eq!(format_elapsed(60_000), "1m 0.0s");
        assert_eq!(format_elapsed(65_320), "1m 5.3s");
        assert_eq!(format_elapsed(3_725_900), "62m 5.9s");
    }

    #[test]
    fn diffs_paint_code_in_the_syntax_palette_behind_their_change_signs() {
        let payload = json!({
            "changes": [{
                "path": "/tmp/picker.py",
                "kind": "update",
                "diff": "@@ -1,2 +1,2 @@\n import json\n-name = 'old'\n+print(\"new\")  # done\n"
            }]
        });
        let diff = file_diffs(&payload).remove(0);
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::theme::install(ui.ctx());
            diff_view(ui, &diff, MAX_DIFF_LINES, None, &mut None);
        });
        output.textures_delta.clear();
        let rows = output
            .shapes
            .iter()
            .filter_map(|entry| match &entry.shape {
                egui::Shape::Text(text) => Some(&text.galley.job),
                _ => None,
            })
            .filter(|job| {
                [" @@", "+ ", "− ", "  "]
                    .iter()
                    .any(|sign| job.text.starts_with(sign))
            })
            .map(|job| {
                job.sections
                    .iter()
                    .map(|section| {
                        let range = section.byte_range.start.0..section.byte_range.end.0;
                        (job.text[range].trim().to_owned(), section.format.color)
                    })
                    .filter(|(text, _)| !text.is_empty())
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let color = |row: &[(String, egui::Color32)], token: &str| {
            row.iter()
                .find(|(text, _)| text == token)
                .map(|(_, color)| *color)
        };
        let [hunk, context, removed, added] = rows.as_slice() else {
            panic!("expected four diff rows, got {rows:?}");
        };
        assert_eq!(hunk, &[("@@ -1,2 +1,2 @@".to_owned(), theme::text_faint())]);
        assert_eq!(color(context, "import"), Some(theme::syntax_keyword()));
        assert_eq!(color(removed, "−"), Some(theme::diff_del()));
        assert_eq!(color(removed, "'old'"), Some(theme::syntax_string()));
        assert_eq!(color(added, "+"), Some(theme::diff_add()));
        assert_eq!(color(added, "print"), Some(theme::syntax_function()));
        assert_eq!(color(added, "\"new\""), Some(theme::syntax_string()));
        assert_eq!(color(added, "# done"), Some(theme::text_faint()));
    }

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
