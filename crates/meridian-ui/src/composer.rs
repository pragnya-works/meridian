//! Message composer with the pickers that apply to the next turn. What runs
//! (agent, model, effort) sits in the box beside the send button; where and
//! how it runs (access, plan, worktree, workspace) sits on the tray the box
//! rests in.

use crate::attachments::{ImageJobs, ImageResult, ImageSource, SelectedAttachment};
use crate::client::ClientCommand;
use crate::context_usage;
use crate::emoji::cluster::{Editable, Field};
use crate::model::{AppModel, ModelCatalog};
use crate::pickers;
use crate::preview::{Preview, PreviewJobs};
use crate::queue_edit::QueueEditor;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, Color32, CornerRadius, Frame, Key, KeyboardShortcut, Layout, Margin, Modifiers, Rect,
    RichText, Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use meridian_core::domain::{ContextUsage, InteractionMode, RunStatus, RuntimeMode, ThreadState};
use meridian_core::ids::RunId;
use meridian_server::attachments::{LIMITS, MAX_FILES, MAX_MESSAGE_BYTES, validate_name};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

pub const COMPOSER_ID: &str = "meridian-composer";

/// Settings the next turn will run with.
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
    /// Another agent, with one of its models or its default.
    Provider {
        id: String,
        model: Option<String>,
    },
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

#[derive(Default)]
pub struct Draft {
    pub text: String,
    pub files: Vec<SelectedAttachment>,
    error: Option<String>,
    preparing_image: Option<mpsc::Receiver<ImageResult>>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty() && self.preparing_image.is_none()
    }

    pub(crate) fn from_text(text: String) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }

    pub fn restore(&mut self, draft: Draft) {
        if !draft.text.is_empty() {
            if !self.text.is_empty() {
                self.text.insert_str(0, "\n\n");
            }
            self.text.insert_str(0, &draft.text);
        }
        let newer = std::mem::replace(&mut self.files, draft.files);
        for file in newer {
            if !self
                .files
                .iter()
                .any(|existing| existing.same_selection(&file))
            {
                self.files.push(file);
            }
        }
        if !self.within_limits() {
            self.error = Some(LIMITS.into());
        }
    }

    fn pasted_bytes(&self) -> usize {
        self.files
            .iter()
            .map(|file| match file {
                SelectedAttachment::File { .. } => 0,
                SelectedAttachment::PastedImage { png, .. } => png.len(),
            })
            .sum()
    }

    fn within_limits(&self) -> bool {
        self.files.len() <= MAX_FILES && self.pasted_bytes() <= MAX_MESSAGE_BYTES
    }

    fn add_files(&mut self, paths: Vec<PathBuf>) {
        self.error = None;
        for path in paths {
            if self
                .files
                .iter()
                .any(|file| matches!(file, SelectedAttachment::File { path: existing, .. } if existing == &path))
            {
                continue;
            }
            if self.files.len() >= MAX_FILES {
                self.error = Some(LIMITS.into());
                break;
            }
            match path.file_name().and_then(|name| name.to_str()) {
                Some(name) => match validate_name(name) {
                    Ok(()) => self.files.push(SelectedAttachment::file(path)),
                    Err(error) => self.error = Some(error),
                },
                None => self.error = Some("Choose files with valid Unicode names.".into()),
            }
        }
    }

    fn start_image(&mut self, source: ImageSource, jobs: &ImageJobs, context: &egui::Context) {
        if self.files.len() >= MAX_FILES || self.pasted_bytes() >= MAX_MESSAGE_BYTES {
            self.error = Some(LIMITS.into());
        } else if self.preparing_image.is_some() {
            self.error = Some("An image is already being prepared.".into());
        } else {
            match jobs.prepare(source, context.clone()) {
                Ok(result) => {
                    self.preparing_image = Some(result);
                    self.error = None;
                }
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn finish_image(&mut self) {
        let Some(receiver) = &self.preparing_image else {
            return;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Could not prepare the pasted image.".into())
            }
        };
        self.preparing_image = None;
        match result {
            Ok(png)
                if self.files.len() < MAX_FILES
                    && self.pasted_bytes() + png.len() <= MAX_MESSAGE_BYTES =>
            {
                let name = std::iter::once("Pasted image.png".to_owned())
                    .chain((2..).map(|index| format!("Pasted image {index}.png")))
                    .find(|name| self.files.iter().all(|file| file.name() != name))
                    .expect("a pasted image name is available");
                self.files
                    .push(SelectedAttachment::PastedImage { name, png });
            }
            Ok(_) => self.error = Some(LIMITS.into()),
            Err(error) => self.error = Some(error),
        }
    }
}

fn paste_image_event(ui: &Ui) -> Option<Arc<egui::ColorImage>> {
    ui.input_mut(|input| {
        let mut pasted = None;
        input.events.retain(|event| {
            if let egui::Event::PasteImage(image) = event {
                if pasted.is_none() {
                    pasted = Some(image.clone());
                }
                false
            } else {
                true
            }
        });
        pasted
    })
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
    /// Checked-out branch of `cwd`, once it has been read.
    pub branch: Option<&'a str>,
    pub request_focus: bool,
    pub hint: &'a str,
    pub compact: bool,
    pub motion: theme::Motion,
    /// The thread's last reported context use; none for a new thread.
    pub context_usage: Option<ContextUsage>,
}

pub fn show(
    ui: &mut Ui,
    model: &mut AppModel,
    input: ComposerInput<'_>,
    commands: &mut Vec<ClientCommand>,
) -> ComposerOutput {
    let mut output = ComposerOutput::default();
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
    input.draft.finish_image();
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
        && input.draft.preparing_image.is_none()
        && input.draft.within_limits();
    let steer_key = focused
        && can_submit
        && input.can_steer
        && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Enter));
    let submit_key =
        focused && can_submit && !steer_key && ui.input_mut(widgets::consume_plain_enter);

    let focus = widgets::ease(ui, id.with("focus-ring"), focused);
    let tray = !input.draft.files.is_empty() || input.draft.preparing_image.is_some();
    let frame = Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(
            1.0_f32,
            theme::border_strong().lerp_to_gamma(theme::accent(), focus * 0.55),
        ))
        .corner_radius(CornerRadius::same(theme::RADIUS_XL))
        // Text and attachments inset by 16; toolbar hit targets by 8, so
        // their glyphs land on the text's left edge. The tray adds the remove
        // badges' overhang above its tiles, which then sit 16 from the top too.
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
    // The box and the row under it are one object: the box rests in a tray a
    // step darker, which carries the shadow for both.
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
                // The sent draft has left the box, so the placeholder says
                // it is on its way; a status line here would reflow the box
                // twice for one send.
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

/// How far the tray shows around the box.
const TRAY_INSET: i8 = 4;

/// The row under the composer: how the turn may act on the left, the
/// workspace it acts on at the right.
fn context_row(
    ui: &mut Ui,
    model: &AppModel,
    input: &ComposerInput<'_>,
    output: &mut ComposerOutput,
) {
    ui.add_space(f32::from(TRAY_INSET) - ui.spacing().item_spacing.y);
    ui.horizontal(|ui| {
        // Puts the controls' glyphs on the composer text's left edge.
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.x = 2.0;
        pickers::access(ui, input.settings, output);
        let plan_capable = model
            .provider(&input.settings.provider)
            .is_some_and(|provider| provider.capabilities.plan_mode);
        if plan_capable {
            pickers::plan_toggle(ui, input.settings, output);
        }
        pickers::worktree_toggle(ui, input.settings, input.worktree_prepared, output);
        // The path is a reminder, not a control: it gives way when the row
        // is too narrow to keep it readable.
        const MIN_PATH: f32 = 96.0;
        let Some(cwd) = input
            .cwd
            .as_deref()
            .filter(|_| ui.available_width() > MIN_PATH)
        else {
            return;
        };
        ui.add_space(12.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(8.0);
            ui.spacing_mut().item_spacing.x = 5.0;
            let icon_room = widgets::ICON_INDICATOR + ui.spacing().item_spacing.x;
            if let Some(branch) = input.branch {
                ui.scope(|ui| {
                    ui.set_max_width(ui.available_width() * 0.4);
                    widgets::truncated(
                        ui,
                        RichText::new(branch)
                            .font(theme::mono(11.5))
                            .color(theme::text_faint()),
                    )
                    .on_hover_text(branch);
                });
                widgets::icon(
                    ui,
                    Icon::Branch,
                    widgets::ICON_INDICATOR,
                    theme::text_faint(),
                );
                ui.add_space(8.0);
            }
            if ui.available_width() < MIN_PATH {
                return;
            }
            ui.scope(|ui| {
                ui.set_max_width(ui.available_width() - icon_room);
                widgets::path_label(ui, cwd, theme::mono(11.5), theme::text_faint());
            });
            widgets::icon(
                ui,
                Icon::Folder,
                widgets::ICON_INDICATOR,
                theme::text_faint(),
            );
        });
    });
}

/// Attachments waiting to be sent, as tiles that wrap onto a second row and
/// then scroll. Returns the index of the tile the user opened.
fn show_draft_tray(
    ui: &mut Ui,
    draft: &mut Draft,
    jobs: &PreviewJobs,
    composer: egui::Id,
) -> Option<usize> {
    let overhang = widgets::REMOVE_BADGE_OVERHANG;
    // Two full rows, then half of the next one so it is clear more files
    // scroll into view.
    let rows = overhang + (widgets::ATTACHMENT_TILE + widgets::ATTACHMENT_GAP) * 2.5;
    let mut preview = None;
    let mut remove = None;
    let scroll = egui::ScrollArea::vertical()
        .id_salt("draft-attachments")
        .max_height(rows)
        .min_scrolled_height(rows)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin {
                    top: overhang as i8,
                    right: overhang as i8,
                    ..Margin::ZERO
                })
                .show(ui, |ui| {
                    widgets::attachment_row(ui, |ui| {
                        for (index, file) in draft.files.iter().enumerate() {
                            let tile = jobs.draft_tile(ui, file);
                            if tile.clicked() {
                                preview = Some(index);
                            }
                            let keyed = tile.has_focus()
                                && ui.input_mut(|input| {
                                    input.consume_key(Modifiers::NONE, Key::Backspace)
                                        || input.consume_key(Modifiers::NONE, Key::Delete)
                                });
                            let label = format!("Remove {}", file.name());
                            if widgets::remove_badge(ui, &tile, &label).clicked() || keyed {
                                remove = Some((index, keyed));
                            }
                        }
                        if draft.preparing_image.is_some() {
                            widgets::preparing_tile(ui, "Preparing pasted image…");
                        }
                    });
                });
        });
    let offset = scroll.state.clamped_offset().y;
    let hidden_above = offset > 0.5;
    let hidden_below = offset + scroll.inner_rect.height() < scroll.content_size.y - 0.5;
    for (hidden, top) in [(hidden_above, true), (hidden_below, false)] {
        if hidden {
            edge_fade(ui, scroll.inner_rect, top, theme::surface());
        }
    }
    if let Some((index, keyed)) = remove {
        draft.files.remove(index);
        draft.error = None;
        if keyed {
            // The focused tile is gone; keep the keyboard in the composer.
            ui.memory_mut(|memory| memory.request_focus(composer));
        }
    }
    preview
}

/// Fades `surface` over scrolled content at one edge of `rect`.
pub(crate) fn edge_fade(ui: &Ui, rect: Rect, top: bool, surface: Color32) {
    const HEIGHT: f32 = 24.0;
    let (band, inner, outer) = if top {
        (
            Rect::from_min_size(rect.min, vec2(rect.width(), HEIGHT)),
            surface,
            Color32::TRANSPARENT,
        )
    } else {
        (
            Rect::from_min_max(pos2(rect.left(), rect.bottom() - HEIGHT), rect.max),
            Color32::TRANSPARENT,
            surface,
        )
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(band.left_top(), inner);
    mesh.colored_vertex(band.right_top(), inner);
    mesh.colored_vertex(band.right_bottom(), outer);
    mesh.colored_vertex(band.left_bottom(), outer);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(mesh);
}

/// Why what is typed was not sent, or cannot be.
pub(crate) fn show_draft_error(ui: &mut Ui, error: Option<&str>) {
    let Some(error) = error else {
        return;
    };
    ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_space(1.0);
        widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::danger());
        ui.add(
            egui::Label::new(
                RichText::new(error)
                    .font(theme::body(12.0))
                    .color(theme::danger()),
            )
            .wrap(),
        );
    });
}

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
    // The editor needs room for a few lines and its actions.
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
                // The bottom panel only offers last frame's height, so let
                // the list claim its full height when it starts scrolling.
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

/// One queued follow-up: its text on the left, its state and actions on
/// the right.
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

pub(crate) enum RoundGlyph {
    Icon(Icon),
    Stop,
}

/// Circular composer action. The primary one is off-white once it can act.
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
