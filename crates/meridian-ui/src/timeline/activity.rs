//! A disclosure for a continuous stretch of successful work before a reply.

use super::tool_label::{Deed, deed};
use super::{
    Entry, RAIL_GAP, RAIL_TEXT, TimelineContext, connect, gap, rail_caret, rail_hover, rail_row,
    tool_title,
};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{Rect, Sense, Ui, pos2};
use meridian_core::domain::{RunStatus, ThreadState, TurnItem, TurnItemKind, TurnItemStatus};

const MIN_ROWS: usize = 4;

fn routine(item: &TurnItem) -> bool {
    item.status == TurnItemStatus::Completed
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

fn summary(group: &[Entry<'_>], next: Option<&Entry<'_>>, state: &ThreadState) -> Option<String> {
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
        if item.run_id.as_ref() != Some(run_id) || !routine(item) {
            return None;
        }
        if item.kind != TurnItemKind::Reasoning {
            let kind = item
                .payload
                .as_ref()
                .and_then(|payload| payload["kind"].as_str())
                .unwrap_or("other");
            let title = tool_title(item, kind);
            let (deed, target) = deed(kind, &title);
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
    cx: &mut TimelineContext<'_>,
) -> Option<Rect> {
    let label = summary(group, next, state)?;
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
    let (rect, node, response) = rail_row(ui, Sense::click());
    if response.clicked() {
        open = !open;
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(open));
    rail_hover(ui, rect, &response, true);
    widgets::paint_icon(ui, node, Icon::List, theme::text_faint());
    let galley = widgets::single_line(
        ui,
        &label,
        theme::medium(13.0),
        theme::text_muted(),
        rect.width() - RAIL_TEXT - 24.0,
    );
    let text = pos2(
        rect.left() + RAIL_TEXT,
        rect.center().y - galley.size().y / 2.0,
    );
    rail_caret(ui, open, text.x + galley.size().x, rect.center().y);
    ui.painter().galley(text, galley, theme::text_muted());
    let mut rail = Some(node);
    if open {
        for entry in group {
            if let Entry::Item(item) = entry {
                gap(ui, RAIL_GAP);
                let next = super::show_item(ui, item, None, state, cx);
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
