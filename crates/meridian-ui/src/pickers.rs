mod choice;
#[cfg(test)]
mod tests;
mod trigger;
mod turn_menu;

use crate::composer::{ComposerOutput, SettingChange, TurnSettings};
use crate::emoji::cluster::{Editable, Field};
use crate::model::AppModel;
use crate::theme;
use crate::widgets::{self, Icon};
pub(crate) use choice::{Choice, choice};
use egui::{
    Color32, CornerRadius, Frame, Margin, Rect, Response, RichText, Sense, Ui, Vec2, pos2, vec2,
};
use meridian_core::domain::{InteractionMode, RuntimeMode, Thread};
use trigger::{Shown, trigger, trigger_as};
pub(crate) use trigger::{popover, popover_id};
pub(crate) use turn_menu::show as agent_and_model;

const LABEL_WIDTH: f32 = 132.0;
const MODEL_LABEL_WIDTH: f32 = 176.0;
const TRIGGER_HEIGHT: f32 = 28.0;

pub(crate) const MODES: [(RuntimeMode, &str, &str); 4] = [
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

fn mode_icon(mode: &RuntimeMode) -> Icon {
    match mode {
        RuntimeMode::ApprovalRequired => Icon::Hand,
        RuntimeMode::AutoAcceptEdits => Icon::Pencil,
        RuntimeMode::Auto => Icon::Shield,
        RuntimeMode::FullAccess => Icon::LockOpen,
    }
}

pub(crate) enum PickerMark {
    Glyph(Icon),
    Logo(egui::ImageSource<'static>),
}

impl PickerMark {
    pub(crate) fn paint(self, ui: &Ui, rect: Rect, color: Color32) {
        match self {
            Self::Glyph(icon) => widgets::paint_icon(ui, rect, icon, color),
            Self::Logo(source) => egui::Image::new(source).paint_at(ui, rect.shrink(1.0)),
        }
    }

    fn paint_quiet(self, ui: &Ui, rect: Rect, color: Color32) {
        match self {
            Self::Glyph(icon) => widgets::paint_icon(ui, rect, icon, color),
            Self::Logo(source) => egui::Image::new(source)
                .tint(color)
                .paint_at(ui, rect.shrink(1.0)),
        }
    }
}

pub(crate) fn agent_badge(ui: &mut Ui, model: &AppModel, thread: &Thread) {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::splat(widgets::ICON_INLINE), Sense::hover());
    let ran = thread.agent_instance_id();
    let next = thread.model_selection.provider_instance_id.as_str();
    provider_mark(ran).paint_quiet(ui, rect, theme::text_muted());
    let label = if ran == next {
        format!("Runs on {}", agent_name(model, ran))
    } else {
        format!(
            "Last ran on {}. Next turn runs on {}",
            agent_name(model, ran),
            agent_name(model, next)
        )
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &label));
    response.on_hover_text(label);
}

fn agent_name<'a>(model: &'a AppModel, id: &'a str) -> &'a str {
    model
        .provider(id)
        .map_or(id, |provider| provider.display_name.as_str())
}

pub(crate) fn provider_mark(id: &str) -> PickerMark {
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
        "gemini" => egui::include_image!("../assets/providers/gemini.svg"),
        _ => return PickerMark::Glyph(Icon::Terminal),
    };
    PickerMark::Logo(source)
}

enum Leading {
    Bare,
    Mark(PickerMark),
    Caution(PickerMark),
}

impl Leading {
    fn width(&self) -> f32 {
        match self {
            Self::Bare => 0.0,
            Self::Mark(_) | Self::Caution(_) => widgets::ICON_INLINE + 6.0,
        }
    }

    fn paint(self, ui: &mut Ui, rect: Rect, color: Color32) {
        match self {
            Self::Bare => {}
            Self::Mark(mark) => mark.paint_quiet(ui, rect, color),
            Self::Caution(mark) => mark.paint(ui, rect, theme::warning()),
        }
    }
}

pub(crate) fn plain_trigger(ui: &mut Ui, name: &str, text: &str) -> Response {
    let reads = Shown::spoken(name, text);
    trigger_as(ui, Leading::Bare, reads, Some(LABEL_WIDTH), true)
}

fn brain_fill(index: usize, count: usize) -> f32 {
    const LOWEST: f32 = 0.4;
    if count < 2 {
        return 1.0;
    }
    LOWEST + (1.0 - LOWEST) * index as f32 / (count - 1) as f32
}

fn paint_brain(ui: &mut Ui, rect: Rect, filled: f32, color: Color32) {
    let filled = ui
        .ctx()
        .animate_value_with_time(ui.scope_id().with("brain-fill"), filled, 0.25);
    widgets::paint_icon(ui, rect, Icon::Brain, color.gamma_multiply(0.35));
    if filled <= 0.0 {
        return;
    }
    let (top, bottom) = (
        rect.top() + rect.height() * 0.1,
        rect.bottom() - rect.height() * 0.1,
    );
    let level = if filled >= 1.0 {
        rect.top()
    } else {
        bottom - (bottom - top) * filled
    };
    let mut inked = ui.new_child(egui::UiBuilder::new());
    inked.shrink_clip_rect(Rect::from_min_max(pos2(rect.left(), level), rect.max));
    widgets::paint_icon(&inked, rect, Icon::Brain, color);
}

fn menu_heading(ui: &mut Ui, text: &str) {
    Frame::new()
        .inner_margin(Margin {
            left: 10,
            right: 10,
            top: 6,
            bottom: 4,
        })
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(theme::medium(11.5))
                    .color(theme::text_faint()),
            );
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
                        theme::text()
                    } else {
                        theme::text_faint()
                    },
                );
                let clear_space = if query.is_empty() {
                    0.0
                } else {
                    CLEAR_SIZE + ui.spacing().item_spacing.x
                };
                let search = ui.add(Field(
                    widgets::bar_text(&mut Editable(query), "Search models")
                        .id(id)
                        .desired_width((ui.available_width() - clear_space).max(0.0)),
                ));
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

pub(crate) fn access(ui: &mut Ui, settings: &TurnSettings, output: &mut ComposerOutput) {
    let mark = PickerMark::Glyph(mode_icon(&settings.runtime_mode));
    let leading = if settings.runtime_mode == RuntimeMode::FullAccess {
        Leading::Caution(mark)
    } else {
        Leading::Mark(mark)
    };
    let response = trigger(ui, leading, mode_label(&settings.runtime_mode), true);
    popover(&response).width(328.0).show(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        menu_heading(ui, "Access");
        for (mode, title, detail) in MODES {
            let selected = mode == settings.runtime_mode;
            let tint = if mode == RuntimeMode::FullAccess {
                theme::warning()
            } else {
                theme::text_muted()
            };
            if choice(
                ui,
                Choice {
                    detail: Some(detail),
                    mark: Some((PickerMark::Glyph(mode_icon(&mode)), tint)),
                    ..Choice::new(selected, title)
                },
            ) && !selected
            {
                output.change = Some(SettingChange::RuntimeMode(mode));
            }
        }
    });
}

pub(crate) fn plan_toggle(ui: &mut Ui, settings: &TurnSettings, output: &mut ComposerOutput) {
    let on = settings.interaction_mode == InteractionMode::Plan;
    if toggle_chip(ui, Icon::List, "Plan", "Plan", on, true)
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

pub(crate) fn worktree_toggle(
    ui: &mut Ui,
    settings: &TurnSettings,
    prepared: bool,
    output: &mut ComposerOutput,
) {
    let on = prepared || settings.worktree_isolation;
    let label = if on { "Worktree on" } else { "Worktree off" };
    let hint = if prepared {
        "This thread stays in its Git worktree. Start a new thread to use the original checkout."
    } else {
        "Run in an isolated Git worktree"
    };
    if toggle_chip(ui, Icon::Branch, "Worktree", label, on, !prepared)
        .on_hover_text(hint)
        .clicked()
    {
        output.change = Some(SettingChange::WorktreeIsolation(!on));
    }
}

fn toggle_chip(
    ui: &mut Ui,
    icon: Icon,
    text: &str,
    label: &str,
    on: bool,
    enabled: bool,
) -> Response {
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), theme::medium(12.5), theme::text_muted());
    let (rect, response) = ui.allocate_exact_size(
        vec2(
            galley.size().x + widgets::ICON_INLINE + 6.0 + 16.0,
            TRIGGER_HEIGHT,
        ),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Switch, enabled && ui.is_enabled(), on, label)
    });
    let hover = widgets::ease(ui, response.id.with("hover"), enabled && response.hovered());
    let active = widgets::ease(ui, response.id.with("on"), on);
    let fill = Color32::TRANSPARENT
        .lerp_to_gamma(theme::surface_hover(), hover)
        .lerp_to_gamma(theme::accent_wash(), active);
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS), fill);
    let color = theme::text_muted()
        .lerp_to_gamma(theme::text_strong(), hover * (1.0 - active))
        .lerp_to_gamma(theme::accent_strong(), active);
    widgets::paint_icon(
        ui,
        Rect::from_center_size(
            pos2(
                rect.left() + 8.0 + widgets::ICON_INLINE / 2.0,
                rect.center().y,
            ),
            Vec2::splat(widgets::ICON_INLINE),
        ),
        icon,
        color,
    );
    ui.painter().galley(
        pos2(
            rect.left() + 8.0 + widgets::ICON_INLINE + 6.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}
