use super::TimelineContext;
use super::forks;
use super::rail::{
    COPY_INSET, RAIL_TEXT, caret, rail_caret, rail_details, rail_hover, rail_row, row_content,
};
use super::rewind;
use crate::preview::{Preview, PreviewJobs};
use crate::widgets::{self, Icon};
use crate::{selection, theme, tokenizer};
use egui::{Align, CornerRadius, Frame, Id, Layout, Margin, Rect, RichText, Sense, Ui, pos2, vec2};
use meridian_core::domain::{Message, Thread, ThreadState, TurnItem, TurnItemStatus};
use meridian_core::ids::RunId;

pub(super) fn reasoning(ui: &mut Ui, item: &TurnItem, cx: &mut TimelineContext<'_>) -> Rect {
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

pub(super) fn disclosure(
    ui: &mut Ui,
    open: &mut bool,
    label: &str,
    name: &str,
    mark: impl FnOnce(&Ui, Rect),
    meta: impl FnOnce(&mut Ui),
) -> Rect {
    let (rect, node, response) = rail_row(ui, Sense::click());
    if response.clicked() {
        *open = !*open;
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(*open));
    rail_hover(ui, rect, &response, true);
    mark(ui, node);
    let meta = row_content(ui, rect, Layout::right_to_left(Align::Center), meta);
    let left = rect.left() + RAIL_TEXT;
    let galley = widgets::single_line(
        ui,
        label,
        theme::medium(13.0),
        theme::text_muted(),
        meta.left().min(rect.right()) - left - 24.0,
    );
    let text = pos2(left, rect.center().y - galley.size().y / 2.0);
    rail_caret(ui, *open, text.x + galley.size().x, rect.center().y);
    if galley.elided {
        response.on_hover_text(label);
    }
    ui.painter().galley(text, galley, theme::text_muted());
    node
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReplyPlace {
    Narration,
    Earlier,
    Newest,
}

pub(super) fn reveal(ui: &mut Ui, area: Rect, item: &TurnItem, always: bool) -> bool {
    let id = ui.make_persistent_id((&item.id, "copied"));
    let shown = always
        || ui.rect_contains_pointer(area)
        || ui.memory(|memory| memory.has_focus(ui.next_auto_id()))
        || widgets::recently_copied(ui, id);
    if !shown {
        ui.set_opacity(0.0);
    }
    shown
}

pub(super) fn prose_styles(ui: &mut Ui, report: bool) {
    let (body, heading, code) = if report {
        (13.0, 15.0, 12.0)
    } else {
        (15.0, 20.0, 13.0)
    };
    let styles = &mut ui.style_mut().text_styles;
    styles.insert(egui::TextStyle::Body, theme::body(body));
    styles.insert(egui::TextStyle::Heading, theme::semibold(heading));
    styles.insert(egui::TextStyle::Monospace, theme::mono(code));
}

pub(super) fn assistant_message(
    ui: &mut Ui,
    item: &TurnItem,
    text: &str,
    (place, ends_turn): (ReplyPlace, bool),
    state: &ThreadState,
    cx: &mut TimelineContext<'_>,
) {
    if text.is_empty() {
        if item.status == TurnItemStatus::Streaming {
            ui.label(RichText::new("…").color(theme::text_muted()));
        }
        return;
    }

    let narrates = place == ReplyPlace::Narration;
    let turn = item.run_id.as_ref().filter(|_| ends_turn);
    let forks = turn.map(|run_id| cx.forks.of_turn(run_id));
    let beside = forks.as_ref().map_or(0.0, |forks| match forks.len() {
        0 => 26.0,
        _ => 50.0,
    });
    let rect = ui.available_rect_before_wrap();
    let message = ui.scope(|ui| {
        if narrates {
            ui.set_max_width((rect.width() - 32.0 - beside).max(0.0));
        }
        prose_styles(ui, item.parent_item_id.is_some());
        crate::markdown::show(ui, cx.markdown, &item.id, text);
    });
    if item.status == TurnItemStatus::Streaming
        || state
            .runs
            .iter()
            .any(|run| Some(&run.id) == item.run_id.as_ref() && run.status.is_active())
    {
        return;
    }
    let actions = ReplyActions {
        item,
        text,
        state,
        turn: turn.zip(forks),
    };
    if narrates {
        let slot = Rect::from_min_max(
            pos2(rect.right() - 24.0 - beside, rect.top() - 0.5),
            pos2(rect.right(), rect.top() + 23.5),
        );
        narration_actions(ui, message.response.rect.union(slot), slot, actions, cx);
    } else {
        let newest = place == ReplyPlace::Newest;
        reply_footer(ui, message.response.rect, newest, actions, cx);
    }
}

struct ReplyActions<'a> {
    item: &'a TurnItem,
    text: &'a str,
    state: &'a ThreadState,
    turn: Option<(&'a RunId, Vec<&'a Thread>)>,
}

fn narration_actions(
    ui: &mut Ui,
    area: Rect,
    slot: Rect,
    reply: ReplyActions<'_>,
    cx: &mut TimelineContext<'_>,
) {
    let ReplyActions {
        item,
        text,
        state,
        turn,
    } = reply;
    row_content(ui, slot, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.scope(|ui| {
            reveal(ui, area, item, false);
            let copy = copy_message(ui, item, text, "Copy response");
            if item.status == TurnItemStatus::Completed {
                copy.on_hover_ui(|ui| show_response_rate(ui, state, item, text));
            }
        });
        if let Some((run_id, forks)) = turn {
            ui.scope(|ui| {
                reveal(ui, area, item, !forks.is_empty());
                forks::turn_button(ui, run_id, &forks, cx);
            });
        }
    });
}

fn reply_footer(
    ui: &mut Ui,
    message: Rect,
    newest: bool,
    reply: ReplyActions<'_>,
    cx: &mut TimelineContext<'_>,
) {
    let ReplyActions {
        item,
        text,
        state,
        turn,
    } = reply;
    let (slot, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    let area = message.union(slot);
    let slot = slot.translate(vec2(-COPY_INSET, 0.0));
    let always = newest || turn.as_ref().is_some_and(|(_, forks)| !forks.is_empty());
    row_content(ui, slot, Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let copy = ui
            .scope(|ui| {
                reveal(ui, area, item, always);
                copy_message(ui, item, text, "Copy response")
            })
            .inner;
        if let Some((run_id, forks)) = turn {
            ui.scope(|ui| {
                reveal(ui, area, item, always);
                forks::turn_button(ui, run_id, &forks, cx);
            });
        }
        ui.add_space(4.0);
        if !copy.has_focus() && !ui.rect_contains_pointer(area) {
            ui.set_opacity(0.0);
        }
        if item.status == TurnItemStatus::Completed && ui.is_rect_visible(copy.rect) {
            show_response_rate(ui, state, item, text);
        }
    });
}

pub(super) fn user_entry(
    ui: &mut Ui,
    item: &TurnItem,
    opens_turn: bool,
    state: &ThreadState,
    cx: &mut TimelineContext<'_>,
) {
    let text = item.text.as_deref().unwrap_or("");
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
        let turn = item.run_id.as_ref().filter(|_| opens_turn);
        let rewind = message
            .and_then(|message| {
                state
                    .runs
                    .iter()
                    .find(|run| run.trigger_message_id.as_ref() == Some(&message.id))
            })
            .map(|run| &run.id)
            .or(item.run_id.as_ref())
            .filter(|_| !item.is_sub_agent_message());
        if !text.is_empty() || turn.is_some() || rewind.is_some() {
            message_actions(ui, area, item, state, (text, turn, rewind), cx);
        }
    });
}

fn message_actions(
    ui: &mut Ui,
    area: Rect,
    item: &TurnItem,
    state: &ThreadState,
    (text, turn, rewound): (&str, Option<&RunId>, Option<&RunId>),
    cx: &mut TimelineContext<'_>,
) {
    let (slot, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    row_content(ui, slot, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if !text.is_empty() {
            ui.scope(|ui| {
                reveal(ui, area, item, false);
                copy_message(ui, item, text, "Copy message");
            });
        }
        if let Some(run_id) = turn {
            ui.scope(|ui| {
                reveal(ui, area, item, false);
                forks::edit_button(ui, run_id, &mut cx.forks);
            });
        }
        if let Some(run_id) = rewound {
            ui.scope(|ui| {
                reveal(ui, area, item, false);
                rewind::button(ui, state, run_id, &mut cx.rewind);
            });
        }
    });
}

pub(super) fn copy_message(
    ui: &mut Ui,
    item: &TurnItem,
    text: &str,
    label: &str,
) -> egui::Response {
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
    let prefix = text.get(..timing.streamed_bytes)?;
    let first = prefix.get(..timing.first_chunk_bytes)?;
    let tokens = tokenizer::count(prefix).checked_sub(tokenizer::count(first))?;
    (tokens > 0).then(|| tokens as f64 * 1_000.0 / timing.elapsed_ms as f64)
}

fn turn_average(state: &ThreadState, item: &TurnItem, text: &str) -> Option<f64> {
    let run_id = item.run_id.as_ref()?;
    let run = state.runs.iter().find(|run| &run.id == run_id)?;
    let seconds = (run.completed_at? - run.started_at?)
        .to_std()
        .ok()?
        .as_secs_f64();
    (seconds > 0.0).then(|| tokenizer::count(text) as f64 / seconds)
}

fn user_message(
    ui: &mut Ui,
    item: &TurnItem,
    text: &str,
    message: Option<&Message>,
    jobs: &PreviewJobs,
) -> Option<Preview> {
    let max_width = ((ui.available_width() * 0.78).min(620.0) - 30.0).max(0.0);
    let message = message.filter(|message| !message.attachments.is_empty());
    let galley = (!text.is_empty()).then(|| {
        let mut format = egui::TextFormat::simple(theme::body(15.0), theme::text_strong());
        format.line_height = Some(23.0);
        let mut job = egui::text::LayoutJob::simple_format(text.to_owned(), format);
        job.wrap.max_width = max_width;
        ui.painter().layout_job(job)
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
            nw: theme::RADIUS_XL,
            ne: theme::RADIUS_XL,
            sw: theme::RADIUS_XL,
            se: theme::RADIUS_SM,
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
                        selection::text(ui, Id::unique((&item.id, "message")), galley);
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
