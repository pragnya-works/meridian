mod activity;
mod agents;
mod checkpoint;
mod diff_view;
mod forks;
mod messages;
mod rail;
mod request;
mod sheet;
mod status;
mod sub_agent_composer;
mod sub_agent_message;
mod subagent;
#[cfg(test)]
mod tests;
mod tool_call;
mod tool_details;
mod tool_facts;
mod tool_label;
mod tool_output;

use crate::client::ClientCommand;
use crate::file_inspector::FileSelection;
use crate::preview::{Preview, PreviewJobs};
use crate::revert::RevertDialog;
use crate::widgets::{self, Icon};
use crate::{plan_dock, selection, theme};
pub(crate) use agents::{at_work as agents_at_work, show as show_agents};
use chrono::{DateTime, Utc};
use egui::{Align, CornerRadius, Frame, Id, Layout, Margin, Rect, RichText, Stroke, Ui, vec2};
use egui_commonmark::CommonMarkCache;
pub(crate) use forks::origin as fork_origin;
pub use forks::{ForkAction, ForkControl};
use meridian_core::domain::{
    Checkpoint, CheckpointStatus, ForkOrigin, ProviderRequestKind, Run, RunStatus, RuntimeRequest,
    ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{MessageId, RunId, TurnItemId};
use messages::{
    ReplyPlace, assistant_message, copy_message, message_actions, reasoning, user_message,
};
use rail::{CONTINUATION_GAP, bring_into_view, connect, entry_gap, gap};
use status::{plan, show_outcome, show_working};
use std::collections::HashSet;
pub use sub_agent_composer::{Control as AgentControl, Drafts as AgentDrafts};
use subagent::SubAgents;
pub(crate) use subagent::{asker, label as asker_label};
pub use tool_call::display_command;
use tool_call::tool_call;

pub struct TimelineContext<'a> {
    pub toggled: &'a mut HashSet<String>,
    pub markdown: &'a mut CommonMarkCache,
    pub commands: &'a mut Vec<ClientCommand>,
    pub preview: &'a mut Option<Preview>,
    pub preview_jobs: &'a PreviewJobs,
    pub file_selection: &'a mut Option<FileSelection>,
    pub agent: &'a mut Option<TurnItemId>,
    pub control: AgentControl<'a>,
    pub revert: &'a mut Option<RevertDialog>,
    pub forks: ForkControl<'a>,
    pub jump_to: Option<MessageId>,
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
    Origin(&'a ForkOrigin),
}

impl Entry<'_> {
    fn run_id(&self) -> Option<&RunId> {
        match self {
            Self::Item(item) => item.run_id.as_ref(),
            Self::Request(request) => request.run_id.as_ref(),
            Self::Outcome(run) => Some(&run.id),
            Self::Checkpoint(checkpoint) => Some(&checkpoint.run_id),
            Self::Origin(_) => None,
        }
    }

    fn is_reply(&self) -> bool {
        matches!(self, Self::Item(item) if item.kind == TurnItemKind::AssistantMessage)
    }

    fn is_step_request(&self) -> bool {
        matches!(self, Self::Request(request)
            if request.parent_item_id.is_some() && request.resolved_at.is_some())
    }

    fn on_rail(&self) -> bool {
        matches!(self, Self::Item(item) if matches!(
            item.kind,
            TurnItemKind::ToolCall | TurnItemKind::CommandOutput | TurnItemKind::Reasoning
        ))
    }
}

fn entries(state: &ThreadState) -> (Vec<Entry<'_>>, SubAgents<'_>) {
    let pending = state
        .runs
        .iter()
        .filter(|run| matches!(run.status, RunStatus::Queued | RunStatus::Steering))
        .map(|run| &run.id)
        .collect::<HashSet<_>>();
    let mut entries = Vec::new();
    let mut agents = SubAgents::default();
    for item in state.turn_items.iter().filter(|item| {
        item.kind != TurnItemKind::UserMessage
            || item.is_sub_agent_message()
            || (item.status != TurnItemStatus::Cancelled
                && item
                    .run_id
                    .as_ref()
                    .is_none_or(|run_id| !pending.contains(run_id)))
    }) {
        if subagent::is_launch(item) {
            agents.below_mut(&item.id);
        }
        match &item.parent_item_id {
            Some(launch) => agents.below_mut(launch).push(Entry::Item(item)),
            None => entries.push(Entry::Item(item)),
        }
    }
    for request in &state.runtime_requests {
        if let Some(launch) = &request.parent_item_id
            && request.resolved_at.is_none()
        {
            agents.wait(launch, &request.kind);
        }
        if request.kind == ProviderRequestKind::UserInput && request.resolved_at.is_none() {
            continue;
        }
        let entries = match &request.parent_item_id {
            Some(launch) if request.resolved_at.is_some() => agents.below_mut(launch),
            _ => &mut entries,
        };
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
            && checkpoint::diff_text(checkpoint).is_empty()
        {
            continue;
        }
        let index = entries
            .iter()
            .rposition(|entry| entry.run_id() == Some(&checkpoint.run_id))
            .map_or(entries.len(), |index| index + 1);
        entries.insert(index, Entry::Checkpoint(checkpoint));
    }
    if let Some(thread) = &state.thread
        && let Some(origin) = &thread.forked_from
    {
        let inherited = state
            .runs
            .iter()
            .filter(|run| run.is_inherited())
            .map(|run| &run.id)
            .collect::<HashSet<_>>();
        let index = entries
            .iter()
            .rposition(|entry| entry.run_id().is_some_and(|run| inherited.contains(run)))
            .map_or(0, |index| index + 1);
        entries.insert(index, Entry::Origin(origin));
    }
    (entries, agents)
}

pub fn show(ui: &mut Ui, state: &ThreadState, cx: &mut TimelineContext<'_>) {
    selection::area(ui, Id::unique("timeline-text"), |ui| {
        show_entries(ui, state, cx);
    });
}

fn show_entries(ui: &mut Ui, state: &ThreadState, cx: &mut TimelineContext<'_>) {
    let pinned = plan_dock::visible_plan_id(state, cx.now);
    let (entries, agents) = entries(state);
    let entries = entries
        .into_iter()
        .filter(|entry| !matches!(entry, Entry::Item(item) if pinned.as_ref() == Some(&item.id)))
        .collect::<Vec<_>>();
    let closing = forks::closing_replies(state);
    let rail = show_rows(ui, &entries, &closing, state, &agents, cx);
    if let Some(run) = state.active_run().filter(|run| {
        run.status != RunStatus::Queued
            || !state
                .thread
                .as_ref()
                .is_some_and(|thread| thread.queue_paused)
    }) {
        if let Some(last) = entries.last() {
            gap(ui, entry_gap(last, true, false));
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

fn show_rows(
    ui: &mut Ui,
    entries: &[Entry<'_>],
    closing: &HashSet<&TurnItemId>,
    state: &ThreadState,
    agents: &SubAgents<'_>,
    cx: &mut TimelineContext<'_>,
) -> Option<Rect> {
    let mut rail = None;
    let mut index = 0;
    while let Some(entry) = entries.get(index) {
        if index > 0 {
            let previous = &entries[index - 1];
            let apart = if previous.is_step_request() || entry.is_step_request() {
                CONTINUATION_GAP
            } else {
                entry_gap(previous, entry.on_rail(), entry.is_reply())
            };
            gap(ui, apart);
        }
        if rail.is_none() && entry.on_rail() {
            let count = entries[index..]
                .iter()
                .take_while(|row| row.on_rail())
                .count();
            let (group, rest) = entries[index..].split_at(count);
            if let Some(node) = activity::show(ui, group, rest.first(), state, agents, cx) {
                rail = Some(node);
                index += count;
                continue;
            }
        }
        index += 1;
        let top = ui.cursor().top();
        let node = match entry {
            Entry::Item(item) => {
                let rest = &entries[index..];
                let closes = closing.contains(&item.id);
                let node = show_item(ui, item, (rest, closes), state, agents, cx);
                if cx
                    .jump_to
                    .as_ref()
                    .is_some_and(|message| shows(item, message))
                {
                    bring_into_view(ui, top);
                }
                node
            }
            Entry::Request(request) => {
                request::show(ui, request, subagent::asker(state, request), cx);
                None
            }
            Entry::Outcome(run) => {
                show_outcome(ui, run);
                None
            }
            Entry::Checkpoint(checkpoint) => {
                checkpoint::show(ui, state, checkpoint, cx);
                None
            }
            Entry::Origin(origin) => {
                forks::origin(ui, origin, &mut cx.forks);
                None
            }
        };
        rail = connect(ui, rail, node);
    }
    rail
}

fn opens_turn(state: &ThreadState, run_id: &RunId, item: &TurnItem) -> bool {
    if state
        .runs
        .iter()
        .any(|run| run.id == *run_id && run.steered_into().is_some())
    {
        return false;
    }
    let first = state.turn_items.iter().find(|item| {
        item.kind == TurnItemKind::UserMessage
            && !item.is_sub_agent_message()
            && item.run_id.as_ref() == Some(run_id)
    });
    first.is_some_and(|first| first.id == item.id)
}

fn shows(item: &TurnItem, message: &MessageId) -> bool {
    matches!(
        item.kind,
        TurnItemKind::UserMessage | TurnItemKind::AssistantMessage
    ) && item
        .payload
        .as_ref()
        .and_then(|payload| payload.get("message_id"))
        .and_then(serde_json::Value::as_str)
        == Some(message.as_str())
}

fn show_item(
    ui: &mut Ui,
    item: &TurnItem,
    (rest, ends_turn): (&[Entry<'_>], bool),
    state: &ThreadState,
    agents: &SubAgents<'_>,
    cx: &mut TimelineContext<'_>,
) -> Option<Rect> {
    let text = item.text.as_deref().unwrap_or("");
    match item.kind {
        TurnItemKind::Reasoning => return Some(reasoning(ui, item, cx)),
        TurnItemKind::ToolCall | TurnItemKind::CommandOutput => {
            return Some(match agents.below(&item.id) {
                Some(_) => subagent::show(ui, item, agents, cx),
                None => tool_call(ui, item, cx),
            });
        }
        TurnItemKind::UserMessage if item.is_sub_agent_message() => {
            sub_agent_message::show(ui, item, state, cx);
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
                if let Some(preview) = user_message(ui, item, text, message, cx.preview_jobs) {
                    *cx.preview = Some(preview);
                }
                let area = ui.min_rect().expand2(vec2(0.0, 28.0));
                let turn = item
                    .run_id
                    .as_ref()
                    .filter(|run| opens_turn(state, run, item));
                if !text.is_empty() || turn.is_some() {
                    message_actions(ui, area, item, text, turn, cx);
                }
            });
        }
        TurnItemKind::AssistantMessage => {
            let next = rest.first();
            let narrates =
                next.is_some_and(|row| row.on_rail() && row.run_id() == item.run_id.as_ref());
            let newest = item.parent_item_id.is_none()
                && rest.iter().all(|entry| match entry {
                    Entry::Checkpoint(_) | Entry::Origin(_) => true,
                    _ => ends_turn && entry.run_id() == item.run_id.as_ref(),
                });
            let place = if narrates {
                ReplyPlace::Narration
            } else if newest {
                ReplyPlace::Newest
            } else {
                ReplyPlace::Earlier
            };
            assistant_message(ui, item, text, (place, ends_turn), state, cx);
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
                selection::text(
                    ui,
                    Id::unique((&item.id, "error")),
                    RichText::new(text)
                        .font(theme::body(13.5))
                        .color(theme::text()),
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
