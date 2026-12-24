//! Sub-agents. What one did sits below the tool call that launched it, folded
//! away until the user asks for it.

use super::{
    Entry, RAIL_GAP, TimelineContext, code_block, disclosure, gap, rail_details, show_rows,
};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{Rect, RichText, Ui};
use meridian_core::domain::{RuntimeRequest, ThreadState, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use std::collections::HashMap;

/// What each sub-agent did, by the tool call that launched it.
#[derive(Default)]
pub(super) struct SubAgents<'a>(HashMap<&'a TurnItemId, Vec<Entry<'a>>>);

impl<'a> SubAgents<'a> {
    /// The rows below `launch`, to add to.
    pub(super) fn below_mut(&mut self, launch: &'a TurnItemId) -> &mut Vec<Entry<'a>> {
        self.0.entry(launch).or_default()
    }

    /// The rows below `launch`, or `None` if it launched no sub-agent.
    pub(super) fn below(&self, launch: &TurnItemId) -> Option<&[Entry<'a>]> {
        self.0.get(launch).map(Vec::as_slice)
    }

    /// Whether the sub-agent still works. An agent can go on while its
    /// sub-agent works in the background, so the launch alone does not tell.
    fn is_live(&self, launch: &TurnItem) -> bool {
        launch.status == TurnItemStatus::Streaming
            || self.below(&launch.id).into_iter().flatten().any(|entry| {
                // A plan stays open for as long as it can still change.
                matches!(entry, Entry::Item(item)
                    if item.kind != TurnItemKind::Plan && self.is_live(item))
            })
    }
}

/// The name of the sub-agent that asks, unless the thread's own agent does.
pub(crate) fn asker<'a>(state: &'a ThreadState, request: &RuntimeRequest) -> Option<&'a str> {
    let launch = request.parent_item_id.as_ref()?;
    let launch = state.turn_items.iter().find(|item| item.id == *launch)?;
    Some(name(launch))
}

/// Names the sub-agent that asks, next to what it asks for.
pub(crate) fn label(ui: &mut Ui, asker: &str) {
    widgets::icon(ui, Icon::Robot, widgets::ICON_INLINE, theme::text_faint());
    widgets::truncated(
        ui,
        RichText::new(asker)
            .font(theme::body(12.5))
            .color(theme::text_muted()),
    )
    .on_hover_text(format!("Asked by a sub-agent: {asker}"));
}

fn name(launch: &TurnItem) -> &str {
    launch.title.as_deref().unwrap_or("Sub-agent")
}

pub(super) fn show(
    ui: &mut Ui,
    launch: &TurnItem,
    below: &[Entry<'_>],
    state: &ThreadState,
    agents: &SubAgents<'_>,
    cx: &mut TimelineContext<'_>,
) -> Rect {
    let id = launch.id.to_string();
    let mut open = cx.is_open(&id, false);
    let live = agents.is_live(launch);
    let steps = below
        .iter()
        .filter(|entry| {
            matches!(entry, Entry::Item(item) if matches!(
                item.kind,
                TurnItemKind::ToolCall | TurnItemKind::CommandOutput
            ))
        })
        .count();
    let (status, color) = match launch.status {
        TurnItemStatus::Failed => (Some("Failed"), theme::danger()),
        TurnItemStatus::Cancelled if !live => (Some("Stopped"), theme::text_faint()),
        _ => (None, theme::text_faint()),
    };
    let title = name(launch);
    let node = disclosure(
        ui,
        &mut open,
        title,
        &format!("Sub-agent: {title}"),
        |ui, node| {
            if live {
                widgets::paint_spinner(ui, node.shrink(0.5), theme::accent());
            } else {
                widgets::paint_icon(ui, node, Icon::Robot, color);
            }
        },
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if let Some(status) = status {
                ui.label(RichText::new(status).font(theme::medium(12.0)).color(color));
            }
            if steps > 0 {
                ui.label(
                    RichText::new(format!("{steps} step{}", if steps == 1 { "" } else { "s" }))
                        .font(theme::mono(11.5))
                        .color(theme::text_faint()),
                );
            }
        },
    );
    if open != cx.is_open(&id, false) {
        cx.toggle(&id);
    }
    if open {
        gap(ui, RAIL_GAP);
        rail_details(ui, |ui| {
            show_rows(ui, below, state, agents, cx);
            if let Some(result) = launch
                .text
                .as_deref()
                .filter(|text| !text.trim().is_empty())
            {
                gap(ui, super::CONTINUATION_GAP);
                let streaming = launch.status == TurnItemStatus::Streaming;
                code_block(ui, &id, Some("Output"), result, 220.0, streaming);
            }
        });
    }
    node
}
