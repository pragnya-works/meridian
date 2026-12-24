use super::rail::{RAIL_TEXT, rail_hover, rail_row, row_content};
use super::tool_call::tool_title;
use super::{Entry, TimelineContext};
use crate::theme;
use crate::widgets::{self, Icon};
use chrono::{DateTime, Utc};
use egui::{Align, Color32, Layout, Rect, RichText, Sense, Ui, Vec2, pos2};
use meridian_core::domain::{
    ProviderRequestKind, RuntimeRequest, ThreadState, TurnItem, TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::TurnItemId;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct SubAgents<'a> {
    below: HashMap<&'a TurnItemId, Vec<Entry<'a>>>,
    waiting: HashMap<&'a TurnItemId, &'a ProviderRequestKind>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Queued,
    Working,
    Waiting(&'static str),
    Stopping,
    Done,
    Failed,
    Stopped,
}

impl Phase {
    pub(super) fn is_live(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Working | Self::Waiting(_) | Self::Stopping
        )
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Working => "Working",
            Self::Waiting(what) => what,
            Self::Stopping => "Stopping",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }

    pub(super) fn color(self) -> Color32 {
        match self {
            Self::Waiting(_) => theme::warning(),
            Self::Failed => theme::danger(),
            Self::Queued | Self::Working | Self::Stopping | Self::Done | Self::Stopped => {
                theme::text_faint()
            }
        }
    }

    pub(super) fn mark(self, ui: &Ui, slot: Rect) {
        match self {
            Self::Working => widgets::paint_spinner(ui, slot.shrink(0.5), theme::accent()),
            Self::Stopping => widgets::paint_spinner(ui, slot.shrink(0.5), self.color()),
            Self::Waiting(_) => {
                ui.painter().circle_filled(slot.center(), 3.5, self.color());
            }
            _ => widgets::paint_icon(ui, slot, Icon::Bot, self.color()),
        }
    }
}

impl<'a> SubAgents<'a> {
    pub(super) fn below_mut(&mut self, launch: &'a TurnItemId) -> &mut Vec<Entry<'a>> {
        self.below.entry(launch).or_default()
    }

    pub(super) fn below(&self, launch: &TurnItemId) -> Option<&[Entry<'a>]> {
        self.below.get(launch).map(Vec::as_slice)
    }

    pub(super) fn wait(&mut self, launch: &'a TurnItemId, on: &'a ProviderRequestKind) {
        self.below_mut(launch);
        self.waiting.insert(launch, on);
    }

    fn items(&self, launch: &TurnItemId) -> impl DoubleEndedIterator<Item = &'a TurnItem> {
        self.below(launch)
            .unwrap_or_default()
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item(item) => Some(*item),
                _ => None,
            })
    }

    pub(super) fn launched_by(
        &self,
        launch: &TurnItemId,
    ) -> impl DoubleEndedIterator<Item = &'a TurnItem> {
        self.items(launch)
            .filter(|item| self.below(&item.id).is_some())
    }

    fn is_live(&self, launch: &TurnItem) -> bool {
        launch.status.is_open()
            || self.items(&launch.id).any(|item| {
                !matches!(item.kind, TurnItemKind::Plan | TurnItemKind::UserMessage)
                    && self.is_live(item)
            })
    }

    pub(super) fn phase(&self, launch: &TurnItem) -> Phase {
        if launch.stop_requested() && self.is_live(launch) {
            return Phase::Stopping;
        }
        match self.waiting.get(&launch.id) {
            Some(ProviderRequestKind::UserInput) => Phase::Waiting("Waiting for your answer"),
            Some(_) => Phase::Waiting("Waiting for your approval"),
            None if launch.status == TurnItemStatus::Failed => Phase::Failed,
            None if launch.is_queued() => Phase::Queued,
            None if self.is_live(launch) => Phase::Working,
            None if launch.status == TurnItemStatus::Cancelled => Phase::Stopped,
            None => Phase::Done,
        }
    }

    pub(super) fn millis(&self, launch: &TurnItem, now: DateTime<Utc>) -> i64 {
        let end = if self.phase(launch).is_live() {
            now
        } else {
            self.last_change(launch)
        };
        (end - launch.created_at).num_milliseconds()
    }

    fn last_change(&self, launch: &TurnItem) -> DateTime<Utc> {
        self.items(&launch.id)
            .map(|item| self.last_change(item))
            .fold(launch.updated_at, DateTime::max)
    }

    fn steps(&self, launch: &TurnItemId) -> usize {
        self.items(launch)
            .filter(|item| {
                matches!(
                    item.kind,
                    TurnItemKind::ToolCall | TurnItemKind::CommandOutput
                )
            })
            .count()
    }

    pub(super) fn steps_label(&self, launch: &TurnItemId) -> Option<String> {
        match self.steps(launch) {
            0 => None,
            1 => Some("1 step".to_owned()),
            steps => Some(format!("{steps} steps")),
        }
    }

    pub(super) fn doing(&self, launch: &TurnItemId) -> String {
        let work = || {
            self.items(launch)
                .rev()
                .filter(|item| !matches!(item.kind, TurnItemKind::Plan | TurnItemKind::UserMessage))
        };
        let Some(item) = work()
            .find(|item| item.status == TurnItemStatus::Streaming)
            .or_else(|| work().next())
        else {
            return "Starting".to_owned();
        };
        match item.kind {
            TurnItemKind::ToolCall | TurnItemKind::CommandOutput => {
                if self.below(&item.id).is_some() {
                    name(item).to_owned()
                } else {
                    let kind = item.payload.as_ref().and_then(|p| p["kind"].as_str());
                    tool_title(item, kind.unwrap_or("other"))
                }
            }
            TurnItemKind::AssistantMessage => "Writing".to_owned(),
            _ => "Thinking".to_owned(),
        }
    }
}

pub(super) fn is_launch(item: &TurnItem) -> bool {
    item.launches_agent()
}

fn flag(item: &TurnItem, name: &str) -> bool {
    let payload = item.payload.as_ref();
    payload.is_some_and(|payload| payload[name] == true)
}

fn given_brief(launch: &TurnItem) -> Option<&str> {
    let text = launch.text.as_deref()?;
    flag(launch, "textIsBrief").then_some(text)
}

pub(super) fn result(launch: &TurnItem) -> Option<&str> {
    let text = launch.text.as_deref()?.trim();
    (!text.is_empty() && !flag(launch, "textIsBrief")).then_some(text)
}

pub(super) fn brief(launch: &TurnItem) -> Option<&str> {
    given_brief(launch)
        .or_else(|| {
            launch
                .payload
                .as_ref()?
                .pointer("/rawInput/prompt")?
                .as_str()
        })
        .map(str::trim)
        .filter(|brief| !brief.is_empty())
}

pub(crate) fn asker<'a>(state: &'a ThreadState, request: &RuntimeRequest) -> Option<&'a str> {
    let launch = request.parent_item_id.as_ref()?;
    let launch = state.turn_items.iter().find(|item| item.id == *launch)?;
    Some(name(launch))
}

pub(crate) fn label(ui: &mut Ui, asker: &str) {
    ui.spacing_mut().item_spacing.x = 6.0;
    let text = RichText::new(asker)
        .font(theme::body(12.5))
        .color(theme::text_muted());
    let icon = |ui: &mut Ui| {
        widgets::icon(ui, Icon::Bot, widgets::ICON_INLINE, theme::text_faint());
    };
    let name = if ui.layout().prefer_right_to_left() {
        let name = widgets::truncated(ui, text);
        icon(ui);
        name
    } else {
        icon(ui);
        widgets::truncated(ui, text)
    };
    name.on_hover_text(format!("Asked by a sub-agent: {asker}"));
}

pub(super) fn name(launch: &TurnItem) -> &str {
    given_brief(launch)
        .and_then(|brief| brief.lines().map(str::trim).find(|line| !line.is_empty()))
        .or(launch.title.as_deref())
        .unwrap_or("Sub-agent")
}

pub(super) fn show(
    ui: &mut Ui,
    launch: &TurnItem,
    agents: &SubAgents<'_>,
    cx: &mut TimelineContext<'_>,
) -> Rect {
    let (rect, node, response) = rail_row(ui, Sense::click());
    let selected = cx.agent.as_ref() == Some(&launch.id);
    if response.clicked() {
        *cx.agent = (!selected).then(|| launch.id.clone());
    }
    let title = name(launch);
    let phase = agents.phase(launch);
    response.widget_info(|| {
        let label = format!("Sub-agent: {title}");
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    rail_hover(ui, rect, &response, true);
    phase.mark(ui, node);
    let meta = row_content(ui, rect, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let color = if selected {
            theme::text_strong()
        } else {
            theme::text_faint()
        };
        widgets::icon(ui, Icon::ChevronRight, widgets::ICON_INDICATOR, color);
        if matches!(phase, Phase::Failed | Phase::Stopped) {
            ui.label(
                RichText::new(phase.label())
                    .font(theme::medium(12.0))
                    .color(phase.color()),
            );
        }
        if let Some(steps) = agents.steps_label(&launch.id) {
            ui.label(
                RichText::new(steps)
                    .font(theme::mono(11.5))
                    .color(theme::text_faint()),
            );
        }
    });
    let left = rect.left() + RAIL_TEXT;
    let room = (meta.left() - 12.0 - left).max(0.0);
    let color = if selected {
        theme::text_strong()
    } else {
        theme::text_muted()
    };
    let name = widgets::single_line(ui, title, theme::medium(13.0), color, room);
    let middle = rect.center().y;
    let after = left + name.size().x + 10.0;
    if name.elided {
        response.on_hover_text(title);
    }
    ui.painter()
        .galley(pos2(left, middle - name.size().y / 2.0), name, color);
    let room = meta.left() - 12.0 - after;
    if phase.is_live() && room > 48.0 {
        let color = theme::text_faint();
        let text = if phase == Phase::Working {
            agents.doing(&launch.id)
        } else {
            phase.label().to_owned()
        };
        let doing = widgets::single_line(ui, &text, theme::body(12.5), color, room);
        ui.painter()
            .galley(pos2(after, middle - doing.size().y / 2.0), doing, color);
    }
    Rect::from_center_size(node.center(), Vec2::splat(widgets::ICON_INLINE))
}
