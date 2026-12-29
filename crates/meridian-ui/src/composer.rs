mod draft;
mod queue;
mod tray;

use crate::attachments::{ImageJobs, ImageSource};
use crate::client::ClientCommand;
use crate::emoji::cluster::{Editable, Field};
use crate::model::{AppModel, ModelCatalog};
use crate::preview::{Preview, PreviewJobs};
use crate::widgets::{self, Icon};
use crate::{context_usage, pickers, theme};
pub use draft::Draft;
use draft::paste_image_event;
use egui::text::{CCursor, CCursorRange};
use egui::{
    Align, CornerRadius, Frame, Key, KeyboardShortcut, Layout, Margin, Modifiers, RichText, Sense,
    Stroke, Ui, Vec2,
};
use meridian_core::domain::{ContextUsage, InteractionMode, RuntimeMode};
use meridian_server::attachments::LIMITS;
pub(crate) use queue::show_queue;
use std::path::PathBuf;
pub(crate) use tray::show_draft_error;
use tray::{TRAY_INSET, context_row, show_draft_tray};

pub const COMPOSER_ID: &str = "meridian-composer";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnSettings {
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub worktree_isolation: bool,
    pub runtime_mode: RuntimeMode,
    pub interaction_mode: InteractionMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingChange {
    Provider { id: String, model: Option<String> },
    Model(Option<String>),
    Effort(Option<String>),
    WorktreeIsolation(bool),
    RuntimeMode(RuntimeMode),
    InteractionMode(InteractionMode),
}

#[derive(Default)]
pub struct ComposerOutput {
    pub submit: Option<Draft>,
    pub preview: Option<Preview>,
    pub stop: bool,
    pub steer: bool,
    pub change: Option<SettingChange>,
}

pub struct ComposerInput<'a> {
    pub draft: &'a mut Draft,
    pub pick_files: &'a dyn Fn() -> Vec<PathBuf>,
    pub image_jobs: &'a ImageJobs,
    pub preview_jobs: &'a PreviewJobs,
    pub accept_drop: bool,
    pub sending: bool,
    pub settings: &'a TurnSettings,
    pub busy: bool,
    pub can_submit: bool,
    pub can_stop: bool,
    pub can_steer: bool,
    pub worktree_prepared: bool,
    pub cwd: Option<String>,
    pub branch: Option<&'a str>,
    pub request_focus: bool,
    pub hint: &'a str,
    pub compact: bool,
    pub motion: theme::Motion,
    pub context_usage: Option<ContextUsage>,
}

pub fn show(
    ui: &mut Ui,
    model: &mut AppModel,
    input: ComposerInput<'_>,
    commands: &mut Vec<ClientCommand>,
) -> ComposerOutput {
    let mut output = ComposerOutput::default();
    input.draft.finish_image();
    input.draft.finish_reopening();
    if input.accept_drop {
        let paths = ui
            .input_mut(|state| std::mem::take(&mut state.raw.dropped_files))
            .into_iter()
            .map(|file| file.path().to_path_buf())
            .collect::<Vec<_>>();
        if !paths.is_empty() {
            input.draft.add_files(paths);
        }
    }
    if let Some(command) = model.ensure_models(&input.settings.provider, input.cwd.clone()) {
        commands.push(command);
    }
    if let Some(selected) = input.settings.model.as_ref()
        && let Some(ModelCatalog::Ready(models)) = model.models(&input.settings.provider)
        && models
            .iter()
            .any(|entry| &entry.id == selected && entry.reasoning_discovery_pending)
        && let Some(command) = model.ensure_model_catalog(
            &input.settings.provider,
            Some(selected.clone()),
            input.cwd.clone(),
        )
    {
        commands.push(command);
    }
    let id = ui.make_persistent_id(COMPOSER_ID);
    let focused = ui.memory(|memory| memory.has_focus(id));
    if focused && input.accept_drop {
        let read_clipboard = ui.input_mut(|input| {
            input.consume_key(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::V)
                | input.consume_key(Modifiers::NONE, Key::Paste)
        });
        let source = paste_image_event(ui)
            .map(ImageSource::Event)
            .or_else(|| read_clipboard.then_some(ImageSource::Clipboard));
        if let Some(source) = source {
            input.draft.start_image(source, input.image_jobs, ui.ctx());
        }
    }
    let can_submit = input.can_submit
        && !input.sending
        && !input.draft.is_preparing()
        && input.draft.within_limits();
    let steer_key = focused
        && can_submit
        && input.can_steer
        && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Enter));
    let submit_key =
        focused && can_submit && !steer_key && ui.input_mut(widgets::consume_plain_enter);

    let focus = widgets::ease(ui, id.with("focus-ring"), focused);
    let tray = !input.draft.files.is_empty() || input.draft.is_preparing();
    let frame = Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(
            1.0_f32,
            theme::border_strong().lerp_to_gamma(theme::accent(), focus * 0.55),
        ))
        .corner_radius(CornerRadius::same(theme::RADIUS_XL))
        .inner_margin(Margin {
            left: 8,
            right: 8,
            top: if tray {
                16 - widgets::REMOVE_BADGE_OVERHANG as i8
            } else if input.compact {
                10
            } else {
                14
            },
            bottom: 8,
        });
    let tray_frame = Frame::new()
        .fill(theme::code())
        .stroke(Stroke::new(1.0_f32, theme::border()))
        .corner_radius(CornerRadius::same(theme::RADIUS_XL + TRAY_INSET as u8))
        .inner_margin(Margin::same(TRAY_INSET))
        .shadow(egui::epaint::Shadow {
            offset: [0, 10],
            blur: 32,
            spread: 0,
            color: theme::shadow(64),
        });
    let mut send_clicked = false;
    let mut steer_clicked = false;
    let mut resting = tray_frame.begin(ui);
    frame.show(&mut resting.content_ui, |ui| {
        ui.set_width(ui.available_width());
        if tray {
            Frame::new()
                .inner_margin(Margin::symmetric(8, 0))
                .show(ui, |ui| {
                    if let Some(index) = show_draft_tray(ui, input.draft, input.preview_jobs, id) {
                        output.preview = Some(Preview::draft(&input.draft.files, index));
                    }
                });
            ui.add_space(6.0);
        }
        egui::ScrollArea::vertical()
            .id_salt("composer-scroll")
            .max_height(if input.compact { 58.0 } else { 220.0 })
            .min_scrolled_height(if input.compact { 58.0 } else { 64.0 })
            .show(ui, |ui| {
                let hint = if input.sending {
                    "Sending…"
                } else {
                    input.hint
                };
                let response = ui.add(Field(
                    egui::TextEdit::multiline(&mut Editable(&mut input.draft.text))
                        .id(id)
                        .frame(Frame::NONE.inner_margin(Margin::symmetric(8, 0)))
                        .hint_text(RichText::new(hint).color(theme::text_faint()))
                        .font(theme::body(14.0))
                        .text_color(theme::text_strong())
                        .desired_rows(if input.compact { 1 } else { 2 })
                        .desired_width(f32::INFINITY)
                        .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)),
                ));
                if input.request_focus {
                    response.request_focus();
                    caret_to_end(ui.ctx(), id, &input.draft.text);
                }
            });
        Frame::new()
            .inner_margin(Margin::symmetric(8, 0))
            .show(ui, |ui| show_draft_error(ui, input.draft.error.as_deref()));
        ui.add_space(if input.compact { 4.0 } else { 10.0 });
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let empty = input.draft.is_empty();
            let ready = !empty && can_submit;
            let (icon, label, hint) = if input.busy {
                (Icon::Queue, "Queue message", "Queue for the next turn")
            } else {
                (Icon::ArrowUp, "Send", "Send")
            };
            send_clicked = round_button(ui, RoundGlyph::Icon(icon), true, ready, label)
                .on_hover_ui(|ui| {
                    widgets::shortcut_tooltip(ui, hint, &["↵"]);
                    widgets::shortcut_tooltip(ui, "New line", &["⇧ ↵"]);
                })
                .clicked();
            if input.can_steer {
                steer_clicked = round_button(
                    ui,
                    RoundGlyph::Icon(Icon::Steer),
                    false,
                    ready,
                    "Steer active turn",
                )
                .on_hover_ui(|ui| {
                    let keys = if cfg!(target_os = "macos") {
                        "⌘↵"
                    } else {
                        "Ctrl ↵"
                    };
                    widgets::shortcut_tooltip(ui, "Steer the active turn now", &[keys]);
                })
                .clicked();
            }
            if input.can_stop {
                output.stop = round_button(ui, RoundGlyph::Stop, false, true, "Stop the agent")
                    .on_hover_text("Stop the agent")
                    .clicked();
            }
            if let Some(usage) = &input.context_usage {
                context_usage::meter(ui, usage);
            }
            ui.with_layout(
                Layout::left_to_right(Align::Center).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let attach = widgets::icon_button_with(
                        ui,
                        Icon::Paperclip,
                        32.0,
                        false,
                        "Attach files",
                        None,
                    )
                    .on_hover_ui(|ui| {
                        ui.label(format!("Choose files or drop them here. {LIMITS}"));
                        let keys = if cfg!(target_os = "macos") {
                            ["⌘V", "⌘⇧V"]
                        } else {
                            ["Ctrl V", "Ctrl ⇧ V"]
                        };
                        widgets::shortcut_tooltip(ui, "Paste an image with", &keys);
                    });
                    if attach.clicked() {
                        let paths = (input.pick_files)();
                        if !paths.is_empty() {
                            input.draft.add_files(paths);
                            ui.ctx().request_repaint();
                        }
                    }
                    pickers::agent_and_model(ui, model, input.settings, input.motion, &mut output);
                },
            );
        });
    });
    context_row(&mut resting.content_ui, model, &input, &mut output);
    resting.end(ui);

    output.steer = steer_key || steer_clicked;
    if (submit_key || send_clicked || output.steer) && !input.draft.is_empty() {
        let mut draft = std::mem::take(input.draft);
        draft.text = draft.text.trim().to_owned();
        output.submit = Some(draft);
    }
    output
}

fn caret_to_end(context: &egui::Context, id: egui::Id, text: &str) {
    let mut state = egui::TextEdit::load_state(context, id).unwrap_or_default();
    let end = CCursor::new(text.chars().count());
    state.cursor.set_char_range(Some(CCursorRange::one(end)));
    state.store(context, id);
}

pub(crate) enum RoundGlyph {
    Icon(Icon),
    Stop,
}

pub(crate) fn round_button(
    ui: &mut Ui,
    glyph: RoundGlyph,
    primary: bool,
    enabled: bool,
    label: &str,
) -> egui::Response {
    const SIZE: f32 = 32.0;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(SIZE), sense);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled() && enabled, label)
    });
    let hover = widgets::ease(ui, response.id.with("hover"), enabled && response.hovered());
    let ready = widgets::ease(ui, response.id.with("ready"), enabled);
    let (fill, fg) = if primary {
        (
            theme::surface_hover()
                .lerp_to_gamma(theme::primary(), ready)
                .lerp_to_gamma(theme::primary_hover(), hover),
            theme::text_faint().lerp_to_gamma(theme::on_primary(), ready),
        )
    } else {
        (
            theme::raised().lerp_to_gamma(theme::border_strong(), hover),
            if enabled {
                theme::text_strong()
            } else {
                theme::text_faint()
            },
        )
    };
    ui.painter().circle_filled(rect.center(), SIZE / 2.0, fill);
    if !primary {
        ui.painter().circle_stroke(
            rect.center(),
            SIZE / 2.0 - 0.5,
            Stroke::new(1.0, theme::border_strong()),
        );
    }
    match glyph {
        RoundGlyph::Icon(icon) => widgets::paint_icon(
            ui,
            egui::Rect::from_center_size(rect.center(), Vec2::splat(widgets::ICON_LABEL)),
            icon,
            fg,
        ),
        RoundGlyph::Stop => {
            ui.painter().rect_filled(
                egui::Rect::from_center_size(rect.center(), Vec2::splat(10.0)),
                CornerRadius::same(2),
                fg,
            );
        }
    }
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        ui.painter().circle_stroke(
            rect.center(),
            SIZE / 2.0 + 1.5,
            Stroke::new(1.0, theme::accent()),
        );
    }
    response
}
