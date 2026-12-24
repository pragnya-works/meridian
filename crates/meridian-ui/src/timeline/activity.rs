//! A disclosure for a continuous stretch of successful work before a reply.

use super::tool_label::{Deed, deed};
use super::{Entry, RAIL_GAP, SubAgents, TimelineContext, connect, disclosure, gap, tool_title};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{Rect, Ui};
use meridian_core::domain::{RunStatus, ThreadState, TurnItem, TurnItemKind, TurnItemStatus};

const MIN_ROWS: usize = 4;

/// A sub-agent is routine when everything it did is.
fn routine(item: &TurnItem, agents: &SubAgents<'_>) -> bool {
    item.status == TurnItemStatus::Completed
        && agents
            .below(&item.id)
            .into_iter()
            .flatten()
            .all(|entry| matches!(entry, Entry::Item(item) if routine(item, agents)))
        && item.kind != TurnItemKind::CommandOutput
        && item.payload.as_ref().is_none_or(|payload| {
            payload
                .get("exitCode")
                .is_none_or(|code| code.is_null() || code.as_i64() == Some(0))
                && payload["success"].as_bool() != Some(false)
                && !matches!(
                    payload["kind"].as_str(),
                    Some("edit" | "delete" | "move" | "write" | "create")
                )
                && !crate::diff::has_file_diffs(payload)
        })
}

fn summary(
    group: &[Entry<'_>],
    next: Option<&Entry<'_>>,
    state: &ThreadState,
    agents: &SubAgents<'_>,
) -> Option<String> {
    if group.len() < MIN_ROWS {
        return None;
    }
    let Entry::Item(answer) = next? else {
        return None;
    };
    let run_id = answer.run_id.as_ref()?;
    if answer.kind != TurnItemKind::AssistantMessage
        || answer.status != TurnItemStatus::Completed
        || answer.text.as_deref().is_none_or(|s| s.trim().is_empty())
        || !state.runs.iter().any(|run| {
            &run.id == run_id && matches!(run.status, RunStatus::Completed | RunStatus::Interrupted)
        })
    {
        return None;
    }
    let mut calls = Vec::new();
    for entry in group {
        let Entry::Item(item) = entry else {
            return None;
        };
        if item.run_id.as_ref() != Some(run_id) || !routine(item, agents) {
            return None;
        }
        if item.kind != TurnItemKind::Reasoning {
            let kind = item
                .payload
                .as_ref()
                .and_then(|payload| payload["kind"].as_str())
                .unwrap_or("other");
            let title = tool_title(item, kind);
            let (deed, target) = if agents.below(&item.id).is_some() {
                (Deed::Delegate, title.as_str())
            } else {
                deed(kind, &title)
            };
            let target = target.to_owned();
            // Reading one file in parts is one file read; a command that
            // ran twice did run twice.
            if deed != Deed::Read || !calls.contains(&(deed, target.clone())) {
                calls.push((deed, target));
            }
        }
    }
    Some(if calls.is_empty() {
        format!("{} thoughts", group.len())
    } else {
        phrase(&calls)
    })
}

/// Words the calls of a group: "Read 2 files, ran 3 commands".
fn phrase(calls: &[(Deed, String)]) -> String {
    let deeds = [
        (Deed::Read, "read", "file"),
        (Deed::Search, "ran", "search"),
        (Deed::Run, "ran", "command"),
        (Deed::Fetch, "fetched", "page"),
        (Deed::Delegate, "ran", "sub-agent"),
        (Deed::Other, "used", "tool"),
    ];
    let mut label = deeds
        .into_iter()
        .filter_map(|(deed, verb, noun)| {
            let count = calls.iter().filter(|(call, _)| *call == deed).count();
            let plural = match (count, deed) {
                (0, _) => return None,
                (1, _) => "",
                (_, Deed::Search) => "es",
                _ => "s",
            };
            Some(format!("{verb} {count} {noun}{plural}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    // Every verb above is ASCII.
    label[..1].make_ascii_uppercase();
    label
}

/// Include the original rail in place when expanded. If the user inspected a
/// detail while the run was live, keep it visible when the answer arrives.
pub(super) fn show(
    ui: &mut Ui,
    group: &[Entry<'_>],
    next: Option<&Entry<'_>>,
    state: &ThreadState,
    agents: &SubAgents<'_>,
    cx: &mut TimelineContext<'_>,
) -> Option<Rect> {
    let label = summary(group, next, state, agents)?;
    let Entry::Item(first) = group.first()? else {
        return None;
    };
    let id = format!("activity:{}", first.id);
    let detail_open = |cx: &TimelineContext<'_>| {
        group
            .iter()
            .any(|entry| matches!(entry, Entry::Item(item) if cx.is_open(item.id.as_str(), false)))
    };
    let mut open = cx.is_open(&id, detail_open(cx));
    let node = disclosure(
        ui,
        &mut open,
        &label,
        &label,
        |ui, node| widgets::paint_icon(ui, node, Icon::List, theme::text_faint()),
        |_| {},
    );
    let mut rail = Some(node);
    if open {
        for entry in group {
            if let Entry::Item(item) = entry {
                gap(ui, RAIL_GAP);
                let next = super::show_item(ui, item, None, state, agents, cx);
                rail = connect(ui, rail, next);
            }
        }
    }
    // A nested click can change the default. Keep the user's outer choice.
    if cx.is_open(&id, detail_open(cx)) != open {
        cx.toggle(&id);
    }
    rail
}
