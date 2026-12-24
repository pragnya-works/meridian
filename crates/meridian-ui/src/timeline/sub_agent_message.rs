//! What the user wrote to a sub-agent, among the steps it took.

use super::sub_agent_composer::{can_message, is_sending, send};
use super::{TimelineContext, copy_message, reveal};
use crate::selection;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, CornerRadius, Frame, Id, Layout, Margin, RichText, TextFormat, Ui, text::LayoutJob, vec2,
};
use meridian_core::domain::{ThreadState, TurnItem, TurnItemStatus};

pub(super) fn show(
    ui: &mut Ui,
    item: &TurnItem,
    state: &ThreadState,
    cx: &mut TimelineContext<'_>,
) {
    let text = item.text.as_deref().unwrap_or_default();
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        bubble(ui, item, text);
        let area = ui.min_rect().expand2(vec2(0.0, 28.0));
        match item.status {
            TurnItemStatus::Failed | TurnItemStatus::Cancelled => {
                undelivered(ui, item, text, state, cx);
            }
            TurnItemStatus::Streaming | TurnItemStatus::Pending => caption(ui, |ui| {
                let sending = RichText::new("Sending…").font(theme::body(12.0));
                ui.label(sending.color(theme::text_faint()));
            }),
            TurnItemStatus::Completed => {
                ui.scope(|ui| {
                    reveal(ui, area, item, false);
                    copy_message(ui, item, text, "Copy message");
                });
            }
        }
    });
}

/// The shape of the user's messages in the chat, at the size of the panel's
/// text.
fn bubble(ui: &mut Ui, item: &TurnItem, text: &str) {
    let frame = Frame::new()
        .fill(theme::surface_hover())
        .corner_radius(CornerRadius {
            nw: theme::RADIUS_LG,
            ne: theme::RADIUS_LG,
            sw: theme::RADIUS_LG,
            se: theme::RADIUS_SM,
        })
        .inner_margin(Margin::symmetric(12, 8));
    let around = frame.total_margin().sum().x;
    let mut format = TextFormat::simple(theme::body(13.0), theme::text_strong());
    format.line_height = Some(20.0);
    let mut job = LayoutJob::simple_format(text.to_owned(), format);
    job.wrap.max_width = (ui.available_width() * 0.86 - around).max(0.0);
    let galley = ui.painter().layout_job(job);
    let width = galley.size().x;
    ui.allocate_ui_with_layout(
        vec2(width + around, 0.0),
        Layout::top_down(Align::Min),
        |ui| {
            frame.show(ui, |ui| {
                ui.set_width(width);
                selection::text(ui, Id::unique((&item.id, "message")), galley);
            });
        },
    );
}

/// The line below a message, as high as the copy button that takes its place.
fn caption(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 24.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            add(ui);
        },
    );
    // It is part of this message, not of the next.
    ui.add_space(8.0);
}

fn undelivered(
    ui: &mut Ui,
    item: &TurnItem,
    text: &str,
    state: &ThreadState,
    cx: &mut TimelineContext<'_>,
) {
    let failed = item.status == TurnItemStatus::Failed;
    let reason = item.payload.as_ref();
    let reason = reason.and_then(|payload| payload["error"].as_str());
    let (label, color, reason) = if failed {
        let reason = reason.unwrap_or("The agent did not take it.");
        ("Not delivered", theme::danger(), reason)
    } else {
        let ended = "The turn ended before the sub-agent confirmed this message.";
        let reason = reason.unwrap_or(ended);
        ("Not confirmed", theme::text_faint(), reason)
    };
    let mut items = state.turn_items.iter();
    let launch = items.find(|launch| Some(&launch.id) == item.parent_item_id.as_ref());
    caption(ui, |ui| {
        if let Some(launch) = launch
            && can_message(launch, &cx.control)
            && !is_sending(launch, &cx.control)
            && widgets::icon_button(ui, Icon::Refresh, 24.0, "Send again").clicked()
        {
            send(launch, text.to_owned(), cx);
        }
        let label = RichText::new(label).font(theme::medium(12.0)).color(color);
        ui.label(label).on_hover_text(reason);
        if failed {
            widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, color).on_hover_text(reason);
        }
    });
}
