use crate::client::ClientCommand;
use crate::preview::Preview;
use crate::queue_edit::QueueEditor;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{Align, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke, Ui, vec2};
use meridian_core::domain::{RunStatus, ThreadState};
use meridian_core::ids::RunId;

pub(crate) fn show_queue(
    ui: &mut Ui,
    state: &ThreadState,
    steer_target: Option<&RunId>,
    editor: &mut QueueEditor,
    connected: bool,
    commands: &mut Vec<ClientCommand>,
) -> Option<Preview> {
    let pending = state
        .runs
        .iter()
        .filter(|run| matches!(run.status, RunStatus::Queued | RunStatus::Steering));
    pending.clone().next()?;
    if let Some(thread) = state.thread.as_ref().filter(|thread| thread.queue_paused) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Queue paused").color(theme::text_muted()));
            let can_resume = state
                .active_run()
                .is_some_and(|run| run.status == RunStatus::Queued);
            ui.add_enabled_ui(can_resume, |ui| {
                if widgets::button(ui, widgets::ButtonKind::Ghost, None, "Resume queue").clicked() {
                    commands.push(ClientCommand::ResumeQueue {
                        thread_id: thread.id.clone(),
                    });
                }
            });
        });
    }
    let messages: std::collections::HashMap<_, _> = state
        .messages
        .iter()
        .map(|message| (&message.id, message))
        .collect();
    let mut attachment_preview = None;
    let editing = state
        .thread
        .as_ref()
        .is_some_and(|thread| editor.is_open_in(&thread.id));
    let list_height = if editing { 96.0 + 176.0 } else { 96.0 };
    Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::symmetric(4, 4))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt((
                    "follow-up-queue",
                    state.thread.as_ref().map(|thread| &thread.id),
                ))
                .max_height(list_height)
                .min_scrolled_height(list_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for run in pending {
                        let Some(message) = run
                            .trigger_message_id
                            .as_ref()
                            .and_then(|id| messages.get(id))
                        else {
                            continue;
                        };
                        ui.push_id(&run.id, |ui| {
                            if editor.is_editing(&run.id) {
                                editor.show(ui, connected, commands);
                                return;
                            }
                            let editable = connected && !editing && run.status == RunStatus::Queued;
                            match queued_row(ui, run, message, steer_target, editable, commands) {
                                Some(RowAction::Preview) => {
                                    attachment_preview = Some(Preview::sent(message, 0));
                                }
                                Some(RowAction::Edit) => editor.open(run, message),
                                None => {}
                            }
                        });
                    }
                });
        });
    ui.add_space(8.0);
    attachment_preview
}

enum RowAction {
    Preview,
    Edit,
}

fn queued_row(
    ui: &mut Ui,
    run: &meridian_core::domain::Run,
    message: &meridian_core::domain::Message,
    steer_target: Option<&RunId>,
    editable: bool,
    commands: &mut Vec<ClientCommand>,
) -> Option<RowAction> {
    let names = message
        .attachments
        .iter()
        .map(|file| file.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let first_line = message.text.lines().next().unwrap_or_default();
    let preview = if names.is_empty() {
        first_line.to_owned()
    } else if first_line.is_empty() {
        names
    } else {
        format!("{first_line} · {names}")
    };
    let accessible_preview = meridian_core::text::prefix(&preview, 60);
    let mut action = None;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(12.0, 0.0)))
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if run.status == RunStatus::Queued {
                let button = widgets::icon_button(
                    ui,
                    Icon::Cross,
                    24.0,
                    &format!("Cancel queued message “{accessible_preview}”"),
                );
                if button.clicked() {
                    commands.push(ClientCommand::CancelQueuedRun {
                        thread_id: run.thread_id.clone(),
                        run_id: run.id.clone(),
                    });
                }
            }
            if let Some(target_run_id) = steer_target.filter(|_| run.status == RunStatus::Queued)
                && widgets::icon_button(
                    ui,
                    Icon::Steer,
                    24.0,
                    &format!("Steer queued message “{accessible_preview}”"),
                )
                .clicked()
            {
                commands.push(ClientCommand::SteerQueuedRun {
                    thread_id: run.thread_id.clone(),
                    run_id: run.id.clone(),
                    target_run_id: target_run_id.clone(),
                });
            }
            if run.status == RunStatus::Queued
                && ui
                    .add_enabled_ui(editable, |ui| {
                        widgets::icon_button(
                            ui,
                            Icon::Pencil,
                            24.0,
                            &format!("Edit queued message “{accessible_preview}”"),
                        )
                    })
                    .inner
                    .clicked()
            {
                action = Some(RowAction::Edit);
            }
            if !message.attachments.is_empty()
                && widgets::icon_button(
                    ui,
                    Icon::Paperclip,
                    24.0,
                    &format!("Preview attachments for “{accessible_preview}”"),
                )
                .clicked()
            {
                action = Some(RowAction::Preview);
            }
            ui.add_space(8.0);
            let label = if run.status == RunStatus::Steering {
                "Steering…"
            } else {
                "Queued"
            };
            ui.label(
                RichText::new(label)
                    .font(theme::body(12.0))
                    .color(theme::text_faint()),
            );
            ui.add_space(12.0);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                widgets::icon(ui, Icon::Queue, widgets::ICON_INLINE, theme::text_faint());
                widgets::truncated(
                    ui,
                    RichText::new(&preview)
                        .font(theme::body(13.0))
                        .color(theme::text()),
                );
            });
        },
    );
    action
}
