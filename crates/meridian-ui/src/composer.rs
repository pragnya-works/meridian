//! Message composer with the provider, model, and access-mode pickers that
//! apply to the next turn.

use crate::client::ClientCommand;
use crate::model::{AppModel, ModelCatalog};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, CornerRadius, Frame, Key, KeyboardShortcut, Layout, Margin, Modifiers, Popup, RichText,
    Sense, Stroke, Ui, Vec2, vec2,
};
use meridian_core::domain::{InteractionMode, RunStatus, RuntimeMode, ThreadState};
use meridian_core::ids::RunId;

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
    pub submit: Option<String>,
    pub stop: bool,
    pub steer: bool,
    pub change: Option<SettingChange>,
}

pub struct ComposerInput<'a> {
    pub text: &'a mut String,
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
    let steer_key = focused
        && input.can_submit
        && input.can_steer
        && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Enter));
    let submit_key = focused
        && input.can_submit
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
                    egui::TextEdit::multiline(input.text)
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
        ui.add_space(if input.compact { 4.0 } else { 8.0 });
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let empty = input.text.trim().is_empty();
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
            send_clicked = round_button(ui, icon, bg, fg, !empty && input.can_submit, label)
                .on_hover_text(hint)
                .clicked();
            if input.can_steer {
                steer_clicked = round_button(
                    ui,
                    Icon::ArrowUp,
                    theme::SURFACE_HOVER,
                    theme::TEXT_STRONG,
                    !empty,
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
    if submit_key || send_clicked || output.steer {
        let text = input.text.trim().to_owned();
        if !text.is_empty() {
            output.submit = Some(text);
            input.text.clear();
        }
    }
    output
}

pub fn show_queue(
    ui: &mut Ui,
    state: &ThreadState,
    steer_target: Option<&RunId>,
    commands: &mut Vec<ClientCommand>,
) {
    let pending = state
        .runs
        .iter()
        .filter(|run| matches!(run.status, RunStatus::Queued | RunStatus::Steering));
    if pending.clone().next().is_none() {
        return;
    }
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
        .map(|message| (&message.id, &message.text))
        .collect();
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
                let Some(text) = run
                    .trigger_message_id
                    .as_ref()
                    .and_then(|id| messages.get(id))
                else {
                    continue;
                };
                let preview = text.lines().next().unwrap_or_default();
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
                            widgets::truncated(
                                ui,
                                RichText::new(preview).color(theme::TEXT_STRONG),
                            );
                        });
                    });
                });
            }
        });
    ui.add_space(6.0);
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
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), sense);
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
    ui.painter().circle_filled(rect.center(), 15.0, fill);
    widgets::paint_icon(
        ui,
        egui::Rect::from_center_size(rect.center(), Vec2::splat(13.0)),
        icon,
        fg,
    );
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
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
            Self::Glyph(icon) => widgets::paint_icon(ui, rect.shrink(1.0), icon, color),
            Self::Logo(source) => {
                let image = egui::Image::new(source).fit_to_exact_size(rect.size());
                match image.load_for_size(ui.ctx(), rect.size()) {
                    Ok(egui::load::TexturePoll::Ready { texture }) => {
                        let size = image.calc_size(rect.size(), Some(texture.size));
                        ui.painter().image(
                            texture.id,
                            egui::Rect::from_center_size(rect.center(), size),
                            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                    }
                    _ => widgets::paint_icon(ui, rect.shrink(1.0), Icon::Sparkle, color),
                }
            }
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
        "gemini" => egui::include_image!("../assets/providers/gemini.svg"),
        "qwen" => egui::include_image!("../assets/providers/qwen.svg"),
        "kilo" => egui::include_image!("../assets/providers/kilo.svg"),
        "goose" => egui::include_image!("../assets/providers/goose.svg"),
        "auggie" => egui::include_image!("../assets/providers/auggie.svg"),
        _ => return PickerMark::Glyph(Icon::Sparkle),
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
    let leading_width = if leading.is_some() { 18.0 } else { 0.0 };
    let width = galley.size().x + leading_width + 30.0;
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
    let mut x = rect.left() + 8.0;
    if let Some(leading) = leading {
        leading.paint(
            ui,
            egui::Rect::from_center_size(egui::pos2(x + 6.0, rect.center().y), Vec2::splat(14.0)),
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
    widgets::paint_icon(
        ui,
        egui::Rect::from_center_size(
            egui::pos2(x + text_size.x + 9.0, rect.center().y + 0.5),
            Vec2::splat(8.0),
        ),
        Icon::ChevronDown,
        theme::TEXT_FAINT,
    );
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
                Vec2::splat(16.0),
            ),
            theme::TEXT_MUTED,
        );
    }
    let check_x = if branded {
        rect.right() - 14.0
    } else {
        rect.left() + 14.0
    };
    let check =
        egui::Rect::from_center_size(egui::pos2(check_x, rect.top() + 15.0), Vec2::splat(11.0));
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
                    14.0,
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
                picker_button(ui, Some(Icon::Sparkle), "Reasoning unavailable", false)
                    .on_hover_text(error);
                return;
            }
            _ => {
                picker_button(ui, Some(Icon::Sparkle), "Loading reasoning…", false);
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
    let response = picker_button(ui, Some(Icon::Sparkle), &label, true);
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
        ui.allocate_exact_size(vec2(galley.size().x + 34.0, 28.0), Sense::click());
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
            egui::pos2(rect.left() + 14.0, rect.center().y),
            Vec2::splat(12.0),
        ),
        Icon::List,
        color,
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 26.0, rect.center().y - galley.size().y / 2.0),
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
