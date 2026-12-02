//! Message composer with the provider, model, and access-mode pickers that
//! apply to the next turn.

use crate::attachments::{ImageJobs, ImageResult, ImageSource, SelectedAttachment};
use crate::client::ClientCommand;
use crate::model::{AppModel, ModelCatalog};
use crate::preview::{self, Preview};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, CornerRadius, Frame, Key, KeyboardShortcut, Layout, Margin, Modifiers, Popup, RichText,
    Sense, Stroke, Ui, Vec2, vec2,
};
use meridian_core::domain::{InteractionMode, RunStatus, RuntimeMode, ThreadState};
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
    Provider(String),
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
                SelectedAttachment::File(_) => 0,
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
                .any(|file| matches!(file, SelectedAttachment::File(existing) if existing == &path))
            {
                continue;
            }
            if self.files.len() >= MAX_FILES {
                self.error = Some(LIMITS.into());
                break;
            }
            match path.file_name().and_then(|name| name.to_str()) {
                Some(name) => match validate_name(name) {
                    Ok(()) => self.files.push(SelectedAttachment::File(path)),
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
    pub accept_drop: bool,
    pub sending: bool,
    pub settings: &'a TurnSettings,
    pub busy: bool,
    pub can_submit: bool,
    pub can_stop: bool,
    pub can_steer: bool,
    pub cwd: Option<String>,
    pub request_focus: bool,
    pub hint: &'a str,
    pub compact: bool,
}

const MODES: [(RuntimeMode, &str, &str); 4] = [
    (
        RuntimeMode::ApprovalRequired,
        "Ask first",
        "Approve every command and file change",
    ),
    (
        RuntimeMode::AutoAcceptEdits,
        "Accept edits",
        "Edit files freely, ask before commands",
    ),
    (
        RuntimeMode::Auto,
        "Auto",
        "Work inside the workspace, ask beyond it",
    ),
    (
        RuntimeMode::FullAccess,
        "Full access",
        "No prompts; the agent can run anything",
    ),
];

pub fn mode_label(mode: &RuntimeMode) -> &'static str {
    MODES
        .iter()
        .find(|(candidate, ..)| candidate == mode)
        .map_or("Full access", |(_, label, _)| label)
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
    let submit_key = focused
        && can_submit
        && !steer_key
        && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));

    let frame = Frame::new()
        .fill(theme::RAISED)
        .stroke(Stroke::new(
            1.0_f32,
            if focused {
                theme::ACCENT.gamma_multiply(0.55)
            } else {
                theme::BORDER_STRONG
            },
        ))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin {
            left: 14,
            right: 10,
            top: if input.compact { 8 } else { 12 },
            bottom: if input.compact { 6 } else { 10 },
        })
        .shadow(egui::epaint::Shadow {
            offset: [0, 6],
            blur: 24,
            spread: 0,
            color: egui::Color32::from_black_alpha(60),
        });
    let mut send_clicked = false;
    let mut steer_clicked = false;
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::ScrollArea::vertical()
            .id_salt("composer-scroll")
            .max_height(if input.compact { 58.0 } else { 220.0 })
            .min_scrolled_height(if input.compact { 58.0 } else { 64.0 })
            .show(ui, |ui| {
                let response = ui.add(
                    egui::TextEdit::multiline(&mut input.draft.text)
                        .id(id)
                        .frame(Frame::NONE)
                        .hint_text(RichText::new(input.hint).color(theme::TEXT_FAINT))
                        .font(theme::body(14.0))
                        .text_color(theme::TEXT_STRONG)
                        .desired_rows(if input.compact { 1 } else { 2 })
                        .desired_width(f32::INFINITY)
                        .margin(Margin::ZERO)
                        .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)),
                );
                if input.request_focus {
                    response.request_focus();
                }
            });
        if let Some(index) = show_draft_files(ui, input.draft) {
            output.preview = Some(Preview::draft(&input.draft.files, index));
        }
        if input.draft.preparing_image.is_some() {
            ui.label(
                RichText::new("Preparing pasted image…")
                    .font(theme::body(12.0))
                    .color(theme::TEXT_MUTED),
            );
        }
        if input.sending {
            ui.label(
                RichText::new("Sending…")
                    .font(theme::body(12.0))
                    .color(theme::TEXT_MUTED),
            );
        }
        ui.add_space(if input.compact { 4.0 } else { 8.0 });
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let empty = input.draft.is_empty();
            let (bg, fg) = if empty {
                (theme::SURFACE_HOVER, theme::TEXT_FAINT)
            } else {
                (theme::ACCENT, theme::ON_ACCENT)
            };
            let (icon, label, hint) = if input.busy {
                (
                    Icon::List,
                    "Queue message",
                    "Queue for the next turn (Enter)",
                )
            } else {
                (Icon::ArrowUp, "Send", "Send (Enter)")
            };
            send_clicked = round_button(ui, icon, bg, fg, !empty && can_submit, label)
                .on_hover_text(hint)
                .clicked();
            if input.can_steer {
                steer_clicked = round_button(
                    ui,
                    Icon::ArrowUp,
                    theme::SURFACE_HOVER,
                    theme::TEXT_STRONG,
                    !empty && can_submit,
                    "Steer active turn",
                )
                .on_hover_text(if cfg!(target_os = "macos") {
                    "Steer active turn (⌘Enter)"
                } else {
                    "Steer active turn (Ctrl+Enter)"
                })
                .clicked();
            }
            if input.can_stop {
                output.stop = round_button(
                    ui,
                    Icon::Stop,
                    theme::SURFACE_HOVER,
                    theme::TEXT_STRONG,
                    true,
                    "Stop the agent",
                )
                .on_hover_text("Stop the agent")
                .clicked();
            }
            ui.with_layout(
                Layout::left_to_right(Align::Center).with_main_wrap(true),
                |ui| {
                    let attach = widgets::icon_button(ui, Icon::Paperclip, 36.0, "Attach files")
                        .on_hover_text(format!(
                            "Choose files or drop them here. {LIMITS}\nPaste an image into the composer with {}.",
                            if cfg!(target_os = "macos") { "⌘V or ⌘⇧V" } else { "Ctrl+V or Ctrl+Shift+V" },
                        ));
                    if attach.clicked() {
                        let paths = (input.pick_files)();
                        if !paths.is_empty() {
                            input.draft.add_files(paths);
                            ui.ctx().request_repaint();
                        }
                    }
                    provider_picker(ui, model, input.settings, &mut output);
                    model_picker(ui, model, input.settings, &mut output);
                    effort_picker(ui, model, input.settings, &mut output);
                    mode_picker(ui, input.settings, &mut output);
                    let plan_capable = model
                        .provider(&input.settings.provider)
                        .is_some_and(|provider| provider.capabilities.plan_mode);
                    if plan_capable {
                        plan_toggle(ui, input.settings, &mut output);
                        worktree_toggle(ui, input.settings, &mut output);
                    }
                },
            );
        });
    });

    output.steer = steer_key || steer_clicked;
    if (submit_key || send_clicked || output.steer) && !input.draft.is_empty() {
        let mut draft = std::mem::take(input.draft);
        draft.text = draft.text.trim().to_owned();
        output.submit = Some(draft);
    }
    output
}

fn show_draft_files(ui: &mut Ui, draft: &mut Draft) -> Option<usize> {
    let mut preview = None;
    if !draft.files.is_empty() {
        let mut remove = None;
        egui::ScrollArea::vertical()
            .id_salt("draft-attachments")
            .max_height(96.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (index, file) in draft.files.iter().enumerate() {
                        let name = file.name();
                        ui.push_id(index, |ui| {
                            Frame::new()
                                .fill(theme::SURFACE_HOVER)
                                .corner_radius(6)
                                .inner_margin(Margin::symmetric(6, 1))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 2.0;
                                        ui.scope(|ui| {
                                            ui.set_max_width(
                                                ui.available_width().min(200.0) - 32.0,
                                            );
                                            if widgets::attachment_button(
                                                ui,
                                                preview::icon_for(name),
                                                name,
                                            )
                                            .clicked()
                                            {
                                                preview = Some(index);
                                            }
                                        });
                                        if widgets::icon_button(
                                            ui,
                                            Icon::Cross,
                                            30.0,
                                            &format!("Remove {name}"),
                                        )
                                        .clicked()
                                        {
                                            remove = Some(index);
                                        }
                                    });
                                });
                        });
                    }
                });
            });
        if let Some(index) = remove {
            draft.files.remove(index);
            draft.error = None;
        }
    }
    if let Some(error) = draft.error.as_deref() {
        ui.label(
            RichText::new(error)
                .font(theme::body(12.0))
                .color(theme::DANGER),
        );
    }
    preview
}

pub fn show_queue(
    ui: &mut Ui,
    state: &ThreadState,
    steer_target: Option<&RunId>,
    commands: &mut Vec<ClientCommand>,
) -> Option<Preview> {
    let pending = state
        .runs
        .iter()
        .filter(|run| matches!(run.status, RunStatus::Queued | RunStatus::Steering));
    pending.clone().next()?;
    if let Some(thread) = state.thread.as_ref().filter(|thread| thread.queue_paused) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Queue paused").color(theme::TEXT_MUTED));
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
    egui::ScrollArea::vertical()
        .id_salt((
            "follow-up-queue",
            state.thread.as_ref().map(|thread| &thread.id),
        ))
        .max_height(108.0)
        .min_scrolled_height(108.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for run in pending {
                let Some(message) = run
                    .trigger_message_id
                    .as_ref()
                    .and_then(|id| messages.get(id))
                else {
                    continue;
                };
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
                let accessible_preview = preview.chars().take(60).collect::<String>();
                ui.push_id(&run.id, |ui| {
                    ui.horizontal(|ui| {
                        let label = if run.status == RunStatus::Steering {
                            "Steering…"
                        } else {
                            "Queued"
                        };
                        ui.label(
                            RichText::new(label)
                                .font(theme::medium(12.0))
                                .color(theme::TEXT_MUTED),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
                            if let Some(target_run_id) =
                                steer_target.filter(|_| run.status == RunStatus::Queued)
                                && widgets::icon_button(
                                    ui,
                                    Icon::ArrowUp,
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
                            if !message.attachments.is_empty()
                                && widgets::icon_button(
                                    ui,
                                    Icon::Paperclip,
                                    32.0,
                                    &format!("Preview attachments for “{accessible_preview}”"),
                                )
                                .clicked()
                            {
                                attachment_preview = Some(Preview::sent(message, 0));
                            }
                            widgets::truncated(
                                ui,
                                RichText::new(&preview).color(theme::TEXT_STRONG),
                            );
                        });
                    });
                });
            }
        });
    ui.add_space(6.0);
    attachment_preview
}

fn round_button(
    ui: &mut Ui,
    icon: Icon,
    bg: egui::Color32,
    fg: egui::Color32,
    enabled: bool,
    label: &str,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(36.0), sense);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled() && enabled, label)
    });
    let fill = if enabled && response.hovered() {
        if bg == theme::ACCENT {
            theme::ACCENT_STRONG
        } else {
            theme::BORDER_STRONG
        }
    } else {
        bg
    };
    ui.painter().circle_filled(rect.center(), 18.0, fill);
    widgets::paint_icon(
        ui,
        egui::Rect::from_center_size(rect.center(), Vec2::splat(widgets::ICON_TOOLBAR)),
        icon,
        fg,
    );
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        ui.painter()
            .circle_stroke(rect.center(), 17.0, Stroke::new(1.0, theme::TEXT_STRONG));
    }
    response
}

/// Borderless picker button: label plus chevron, highlighted on hover.
fn worktree_toggle(ui: &mut Ui, settings: &TurnSettings, output: &mut ComposerOutput) {
    let label = if settings.worktree_isolation {
        "Worktree on"
    } else {
        "Worktree off"
    };
    if picker_button(ui, None, label, true).clicked() {
        output.change = Some(SettingChange::WorktreeIsolation(
            !settings.worktree_isolation,
        ));
    }
}

enum PickerMark {
    Glyph(Icon),
    Logo(egui::ImageSource<'static>),
}

impl PickerMark {
    fn paint(self, ui: &Ui, rect: egui::Rect, color: egui::Color32) {
        match self {
            Self::Glyph(icon) => widgets::paint_icon(ui, rect, icon, color),
            Self::Logo(source) => egui::Image::new(source).paint_at(ui, rect.shrink(1.0)),
        }
    }
}

fn provider_mark(id: &str) -> PickerMark {
    let source = match id {
        "claude" => egui::include_image!("../assets/providers/claude.svg"),
        "codex" => egui::include_image!("../assets/providers/codex.svg"),
        "opencode" => egui::include_image!("../assets/providers/opencode.svg"),
        "kiro" => egui::include_image!("../assets/providers/kiro.svg"),
        "devin" => egui::include_image!("../assets/providers/devin.svg"),
        "factory-droid" => egui::include_image!("../assets/providers/factory-droid.svg"),
        "qwen" => egui::include_image!("../assets/providers/qwen.svg"),
        "kilo" => egui::include_image!("../assets/providers/kilo.svg"),
        "goose" => egui::include_image!("../assets/providers/goose.svg"),
        "auggie" => egui::include_image!("../assets/providers/auggie.svg"),
        _ => return PickerMark::Glyph(Icon::Terminal),
    };
    PickerMark::Logo(source)
}

fn picker_button(ui: &mut Ui, leading: Option<Icon>, label: &str, enabled: bool) -> egui::Response {
    picker_button_with_mark(ui, leading.map(PickerMark::Glyph), label, enabled)
}

fn picker_button_with_mark(
    ui: &mut Ui,
    leading: Option<PickerMark>,
    label: &str,
    enabled: bool,
) -> egui::Response {
    let color = if enabled {
        theme::TEXT_MUTED
    } else {
        theme::TEXT_FAINT
    };
    let galley = widgets::single_line(ui, label, theme::medium(12.5), color, 132.0);
    let elided = galley.elided;
    const PADDING: f32 = 8.0;
    const GAP: f32 = 6.0;
    let leading_width = if leading.is_some() {
        widgets::ICON_INLINE + GAP
    } else {
        0.0
    };
    let trailing_width = if enabled {
        GAP + widgets::ICON_INDICATOR
    } else {
        0.0
    };
    let width = galley.size().x + leading_width + PADDING * 2.0 + trailing_width;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, 28.0), sense);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled() && enabled, label)
    });
    let hovered = enabled && response.hovered();
    if hovered {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_SM),
            theme::SURFACE_HOVER,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let color = if hovered { theme::TEXT_STRONG } else { color };
    let mut x = rect.left() + PADDING;
    if let Some(leading) = leading {
        leading.paint(
            ui,
            egui::Rect::from_min_size(
                egui::pos2(x, rect.center().y - widgets::ICON_INLINE / 2.0),
                Vec2::splat(widgets::ICON_INLINE),
            ),
            color,
        );
        x += leading_width;
    }
    let text_size = galley.size();
    ui.painter().galley(
        egui::pos2(x, rect.center().y - text_size.y / 2.0),
        galley,
        color,
    );
    if enabled {
        widgets::paint_icon(
            ui,
            egui::Rect::from_center_size(
                egui::pos2(
                    rect.right() - PADDING - widgets::ICON_INDICATOR / 2.0,
                    rect.center().y,
                ),
                Vec2::splat(widgets::ICON_INDICATOR),
            ),
            Icon::ChevronDown,
            color,
        );
    }
    if elided {
        response.on_hover_text(label)
    } else {
        response
    }
}

/// One option in a picker menu: check mark, title, optional description.
fn menu_option(ui: &mut Ui, selected: bool, title: &str, detail: Option<&str>) -> bool {
    menu_option_with_mark(ui, selected, title, detail, None)
}

fn menu_option_with_mark(
    ui: &mut Ui,
    selected: bool,
    title: &str,
    detail: Option<&str>,
    mark: Option<PickerMark>,
) -> bool {
    let height = if detail.is_some() { 44.0 } else { 30.0 };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), title));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_SM),
            theme::SURFACE_HOVER,
        );
    }
    let branded = mark.is_some();
    if let Some(mark) = mark {
        mark.paint(
            ui,
            egui::Rect::from_center_size(
                egui::pos2(rect.left() + 16.0, rect.center().y),
                Vec2::splat(widgets::ICON_LABEL),
            ),
            theme::TEXT_MUTED,
        );
    }
    let check_x = if branded {
        rect.right() - 14.0
    } else {
        rect.left() + 14.0
    };
    let check = egui::Rect::from_center_size(
        egui::pos2(check_x, rect.top() + 15.0),
        Vec2::splat(widgets::ICON_INDICATOR),
    );
    if selected {
        widgets::paint_icon(ui, check, Icon::Check, theme::ACCENT_STRONG);
    }
    let title_color = if selected {
        theme::TEXT_STRONG
    } else {
        theme::TEXT
    };
    let text_x = rect.left() + if branded { 34.0 } else { 28.0 };
    let text_width = rect.right() - text_x - if branded { 28.0 } else { 10.0 };
    let painter = ui.painter().with_clip_rect(rect);
    let title_galley =
        widgets::single_line(ui, title, theme::medium(13.0), title_color, text_width);
    let mut elided = title_galley.elided;
    painter.galley(
        egui::pos2(text_x, rect.top() + 15.0 - title_galley.size().y / 2.0),
        title_galley,
        title_color,
    );
    if let Some(detail) = detail {
        let galley =
            widgets::single_line(ui, detail, theme::body(11.5), theme::TEXT_FAINT, text_width);
        elided |= galley.elided;
        painter.galley(
            egui::pos2(text_x, rect.top() + 32.0 - galley.size().y / 2.0),
            galley,
            theme::TEXT_FAINT,
        );
    }
    if elided {
        response.clone().on_hover_text(match detail {
            Some(detail) => format!("{title}\n{detail}"),
            None => title.to_owned(),
        });
    }
    response.clicked()
}

fn menu_frame() -> Frame {
    Frame::new()
        .fill(theme::RAISED)
        .stroke(Stroke::new(1.0_f32, theme::BORDER_STRONG))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(5))
        .shadow(egui::epaint::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: egui::Color32::from_black_alpha(120),
        })
}

fn provider_picker(
    ui: &mut Ui,
    model: &AppModel,
    settings: &TurnSettings,
    output: &mut ComposerOutput,
) {
    let label = model
        .provider(&settings.provider)
        .map_or(settings.provider.as_str(), |provider| {
            provider.display_name.as_str()
        });
    let response =
        picker_button_with_mark(ui, Some(provider_mark(&settings.provider)), label, true);
    let screen = ui.ctx().content_rect();
    let room = (response.rect.top() - screen.top()).max(screen.bottom() - response.rect.bottom());
    Popup::menu(&response)
        .frame(menu_frame())
        .width(248.0)
        .gap(6.0)
        .show(|ui| {
            egui::ScrollArea::vertical()
                .max_height((room - 26.0).clamp(72.0, 320.0))
                .show(ui, |ui| {
                    for provider in &model.providers {
                        let selected = provider.instance_id == settings.provider;
                        if menu_option_with_mark(
                            ui,
                            selected,
                            &provider.display_name,
                            Some(&provider.driver),
                            Some(provider_mark(&provider.instance_id)),
                        ) && !selected
                        {
                            output.change =
                                Some(SettingChange::Provider(provider.instance_id.clone()));
                        }
                    }
                });
        });
}

fn model_picker(
    ui: &mut Ui,
    model: &AppModel,
    settings: &TurnSettings,
    output: &mut ComposerOutput,
) {
    match model.models(&settings.provider) {
        Some(ModelCatalog::Ready(models)) if models.iter().any(|option| !option.id.is_empty()) => {
            let label = settings
                .model
                .as_ref()
                .map(|id| {
                    models
                        .iter()
                        .find(|option| &option.id == id)
                        .map_or(id.as_str(), |option| option.name.as_str())
                })
                .unwrap_or("Default model");
            let response = picker_button(ui, None, label, true);
            model_menu(ui, &response, models, settings.model.as_deref(), output);
        }
        Some(ModelCatalog::Loading) => {
            picker_button(ui, None, "Loading models…", false);
        }
        Some(ModelCatalog::Failed(error)) => {
            picker_button(ui, None, "Default model", false).on_hover_text(error);
        }
        _ => {}
    }
}

fn model_menu(
    ui: &Ui,
    button: &egui::Response,
    models: &[meridian_provider::ModelOption],
    selected: Option<&str>,
    output: &mut ComposerOutput,
) {
    let query_id = button.id.with("model-search");
    let mut query = if button.clicked() {
        String::new()
    } else {
        ui.data_mut(|data| data.get_temp::<String>(query_id))
            .unwrap_or_default()
    };
    const WIDTH: f32 = 320.0;
    let screen = ui.ctx().content_rect();
    let room = (button.rect.top() - screen.top()).max(screen.bottom() - button.rect.bottom());
    Popup::menu(button)
        .frame(menu_frame().inner_margin(Margin::same(8)))
        .width(WIDTH)
        .gap(6.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(WIDTH);
            let changed = model_search(ui, &mut query, button.clicked());
            ui.add_space(3.0);
            if query.trim().is_empty() && menu_option(ui, selected.is_none(), "Default model", None)
            {
                output.change = Some(SettingChange::Model(None));
                ui.close();
            }
            let needle = query.trim().to_lowercase();
            let matches = models
                .iter()
                .filter(|model| {
                    !model.id.is_empty()
                        && (needle.is_empty()
                            || model.name.to_lowercase().contains(&needle)
                            || model.id.to_lowercase().contains(&needle))
                })
                .collect::<Vec<_>>();
            if matches.is_empty() {
                Frame::new()
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("No matching models")
                                .font(theme::body(13.0))
                                .color(theme::TEXT_MUTED),
                        );
                    });
            } else {
                const ROW_HEIGHT: f32 = 30.0;
                let spacing = ui.spacing().item_spacing.y;
                let stride = ROW_HEIGHT + spacing;
                let budget = (room - 110.0).clamp(60.0, 320.0);
                let list_height = (budget / stride).floor() * stride - spacing;
                let mut list = egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .max_height(list_height.max(ROW_HEIGHT));
                if button.clicked() || changed {
                    list = list.vertical_scroll_offset(0.0);
                }
                list.show_rows(ui, ROW_HEIGHT, matches.len(), |ui, rows| {
                    for model in &matches[rows] {
                        if menu_option(ui, selected == Some(model.id.as_str()), &model.name, None) {
                            output.change = Some(SettingChange::Model(Some(model.id.clone())));
                            ui.close();
                        }
                    }
                });
            }
            ui.data_mut(|data| data.insert_temp(query_id, query));
        });
}

fn model_search(ui: &mut Ui, query: &mut String, autofocus: bool) -> bool {
    widgets::input_bar()
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                const CLEAR_SIZE: f32 = 24.0;
                ui.spacing_mut().item_spacing.x = 8.0;
                let id = ui.make_persistent_id("model-search");
                let focused = autofocus || ui.memory(|memory| memory.has_focus(id));
                widgets::icon(
                    ui,
                    Icon::Search,
                    widgets::ICON_INLINE,
                    if focused {
                        theme::ACCENT_STRONG
                    } else {
                        theme::TEXT_MUTED
                    },
                );
                let clear_space = if query.is_empty() {
                    0.0
                } else {
                    CLEAR_SIZE + ui.spacing().item_spacing.x
                };
                let search = ui.add(
                    widgets::bar_text(query, "Search models")
                        .id(id)
                        .desired_width((ui.available_width() - clear_space).max(0.0)),
                );
                let cleared = clear_space > 0.0
                    && widgets::icon_button(ui, Icon::Cross, CLEAR_SIZE, "Clear search").clicked();
                if cleared {
                    query.clear();
                }
                if autofocus || cleared {
                    search.request_focus();
                }
                search.changed() || cleared
            })
            .inner
        })
        .inner
}

fn effort_picker(
    ui: &mut Ui,
    model: &AppModel,
    settings: &TurnSettings,
    output: &mut ComposerOutput,
) {
    let Some(ModelCatalog::Ready(models)) = model.models(&settings.provider) else {
        return;
    };
    let active_model = match settings.model.as_deref() {
        Some(selected) => models.iter().find(|option| option.id == selected),
        None => models.iter().find(|option| option.is_default),
    };
    let Some(mut active_model) = active_model else {
        return;
    };
    if active_model.reasoning_discovery_pending {
        match model.selected_model_options(&settings.provider, &active_model.id) {
            Some(ModelCatalog::Ready(models)) => {
                let Some(selected) = models.iter().find(|option| option.id == active_model.id)
                else {
                    return;
                };
                active_model = selected;
            }
            Some(ModelCatalog::Failed(error)) => {
                picker_button(ui, Some(Icon::Sliders), "Reasoning unavailable", false)
                    .on_hover_text(error);
                return;
            }
            _ => {
                picker_button(ui, Some(Icon::Sliders), "Loading reasoning…", false);
                return;
            }
        }
    }
    if active_model.reasoning_efforts.is_empty() {
        return;
    }
    let effort_label = |id: &str| {
        active_model
            .reasoning_efforts
            .iter()
            .find(|effort| effort.id == id)
            .map_or_else(|| id.to_owned(), |effort| effort.label().to_owned())
    };
    let selected_effort = settings.effort.as_deref().filter(|id| {
        active_model
            .reasoning_efforts
            .iter()
            .any(|effort| effort.id == *id)
    });
    let label = selected_effort
        .map(effort_label)
        .unwrap_or_else(|| "Reasoning".to_owned());
    let response = picker_button(ui, Some(Icon::Sliders), &label, true);
    Popup::menu(&response)
        .frame(menu_frame())
        .width(300.0)
        .gap(6.0)
        .show(|ui| {
            let default_detail = active_model
                .default_reasoning_effort
                .as_deref()
                .filter(|effort| !effort_label(effort).eq_ignore_ascii_case("default"))
                .map(|effort| format!("Model default: {}", effort_label(effort)));
            if menu_option(
                ui,
                selected_effort.is_none(),
                "Model default",
                default_detail.as_deref(),
            ) {
                output.change = Some(SettingChange::Effort(None));
            }
            for effort in &active_model.reasoning_efforts {
                let selected = settings.effort.as_ref() == Some(&effort.id);
                if !selected
                    && active_model.default_reasoning_effort.as_ref() == Some(&effort.id)
                    && effort.label().eq_ignore_ascii_case("default")
                {
                    continue;
                }
                let detail =
                    (!effort.description.is_empty()).then_some(effort.description.as_str());
                if menu_option(ui, selected, effort.label(), detail) && !selected {
                    output.change = Some(SettingChange::Effort(Some(effort.id.clone())));
                }
            }
        });
}

fn mode_picker(ui: &mut Ui, settings: &TurnSettings, output: &mut ComposerOutput) {
    let response = picker_button(
        ui,
        Some(Icon::Shield),
        mode_label(&settings.runtime_mode),
        true,
    );
    Popup::menu(&response)
        .frame(menu_frame())
        .width(300.0)
        .gap(6.0)
        .show(|ui| {
            for (mode, title, detail) in MODES {
                let selected = mode == settings.runtime_mode;
                if menu_option(ui, selected, title, Some(detail)) && !selected {
                    output.change = Some(SettingChange::RuntimeMode(mode));
                }
            }
        });
}

fn plan_toggle(ui: &mut Ui, settings: &TurnSettings, output: &mut ComposerOutput) {
    let on = settings.interaction_mode == InteractionMode::Plan;
    let galley = ui.painter().layout_no_wrap(
        "Plan".to_owned(),
        theme::medium(12.5),
        if on {
            theme::ACCENT_STRONG
        } else {
            theme::TEXT_MUTED
        },
    );
    let (rect, response) =
        ui.allocate_exact_size(vec2(galley.size().x + 38.0, 28.0), Sense::click());
    let fill = if on {
        theme::ACCENT_WASH
    } else if response.hovered() {
        theme::SURFACE_HOVER
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS_SM), fill);
    let color = if on {
        theme::ACCENT_STRONG
    } else {
        theme::TEXT_MUTED
    };
    widgets::paint_icon(
        ui,
        egui::Rect::from_center_size(
            egui::pos2(rect.left() + 16.0, rect.center().y),
            Vec2::splat(widgets::ICON_INLINE),
        ),
        Icon::List,
        color,
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 30.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    if response
        .on_hover_text("Plan before making changes")
        .clicked()
    {
        output.change = Some(SettingChange::InteractionMode(if on {
            InteractionMode::Default
        } else {
            InteractionMode::Plan
        }));
    }
}
