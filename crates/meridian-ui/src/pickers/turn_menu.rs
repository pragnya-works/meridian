//! The composer's one control for what runs the next turn. Its button reads
//! the model and how hard it thinks; its menu lists the models with what each
//! is for, then opens the effort slider and the agents to the side.

use super::{
    Leading, PickerMark, Shown, agent_name, popover, popover_id, provider_mark, trigger_as,
};
use crate::composer::{ComposerOutput, SettingChange, TurnSettings};
use crate::effort;
use crate::model::{AppModel, ModelCatalog};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::containers::menu::{MenuConfig, SubMenu};
use egui::{
    Color32, CornerRadius, Margin, Popup, PopupCloseBehavior, Rect, RectAlign, Response, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2,
};
use meridian_provider::ModelOption;

const WIDTH: f32 = 340.0;
const PAD: i8 = 6;
/// A row with a line under its title, and one without.
const TALL: f32 = 48.0;
const SHORT: f32 = 32.0;
const INSET: f32 = 10.0;
/// Models listed before the rest move behind "More models".
const FEATURED: usize = 4;
/// A side list longer than this gets a search field.
const SEARCHABLE: usize = 8;
/// What has been typed into that field, until the menu next opens or the
/// thread changes agent.
const QUERY: &str = "turn-menu-search";

/// What the thread's model offers for reasoning.
enum Reasoning<'a> {
    None,
    Loading,
    Unavailable(&'a str),
    Levels(Vec<effort::Level<'a>>, effort::Selection),
}

fn reasoning<'a>(model: &'a AppModel, settings: &TurnSettings) -> Reasoning<'a> {
    let Some(ModelCatalog::Ready(models)) = model.models(&settings.provider) else {
        return Reasoning::None;
    };
    let Some(mut active) = current(models, settings.model.as_deref()) else {
        return Reasoning::None;
    };
    if active.reasoning_discovery_pending {
        match model.selected_model_options(&settings.provider, &active.id) {
            Some(ModelCatalog::Ready(models)) => {
                let Some(found) = models.iter().find(|option| option.id == active.id) else {
                    return Reasoning::None;
                };
                active = found;
            }
            Some(ModelCatalog::Failed(error)) => return Reasoning::Unavailable(error),
            _ => return Reasoning::Loading,
        }
    }
    let levels = effort::levels(active);
    if levels.is_empty() {
        return Reasoning::None;
    }
    let selection = effort::Selection::new(&levels, active, settings.effort.as_deref());
    Reasoning::Levels(levels, selection)
}

/// The catalog entry the thread runs: the pinned one, or the agent's default.
fn current<'a>(models: &'a [ModelOption], pinned: Option<&str>) -> Option<&'a ModelOption> {
    match pinned {
        Some(id) => models.iter().find(|option| option.id == id),
        None => models.iter().find(|option| option.is_default),
    }
}

/// The level the thread will run at, and whether it is one that lights up.
fn level<'a>(reasoning: &Reasoning<'a>) -> Option<(usize, usize, &'a str, bool)> {
    let Reasoning::Levels(levels, selection) = reasoning else {
        return None;
    };
    let index = selection.explicit.or(selection.default)?;
    let hot = selection.explicit.is_some() && effort::heat(index, levels.len()) > 0.0;
    Some((index, levels.len(), levels[index].label, hot))
}

pub(crate) fn show(
    ui: &mut Ui,
    model: &AppModel,
    settings: &TurnSettings,
    motion: theme::Motion,
    output: &mut ComposerOutput,
) {
    let reasoning = reasoning(model, settings);
    let button = trigger(ui, model, settings, &reasoning);
    if button.clicked() {
        forget_query(ui);
    }
    popover(&button)
        .align(RectAlign::TOP_START)
        .align_alternatives(&[RectAlign::BOTTOM_START])
        .frame(widgets::menu_frame().inner_margin(Margin::same(PAD)))
        .width(WIDTH)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(WIDTH);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            models(ui, model, settings, output);
            rule(ui);
            effort_row(ui, &reasoning, motion, output);
            agent_row(ui, model, settings, output);
        });
}

fn forget_query(ui: &Ui) {
    ui.data_mut(|data| data.remove::<String>(egui::Id::unique(QUERY)));
}

/// The button: the agent's mark, the model, and quietly the effort.
fn trigger(
    ui: &mut Ui,
    model: &AppModel,
    settings: &TurnSettings,
    reasoning: &Reasoning<'_>,
) -> Response {
    let agent = agent_name(model, &settings.provider);
    let mut reads = match model.models(&settings.provider) {
        Some(ModelCatalog::Ready(models)) if models.iter().any(|option| !option.id.is_empty()) => {
            match (&settings.model, current(models, settings.model.as_deref())) {
                (Some(id), found) => Shown::named(found.map_or(id, |option| &option.name)),
                (None, Some(option)) => Shown::inherited("Default model", &option.name),
                (None, None) => Shown::named("Default model"),
            }
        }
        // With no list to name a model from, the button is named for its agent.
        Some(ModelCatalog::Loading) => Shown::spoken(agent, "Loading models…"),
        Some(ModelCatalog::Failed(_)) => Shown::spoken(agent, "Default model"),
        _ => Shown::named(agent),
    };
    // A model reads at full strength whether or not it was pinned.
    reads.color = None;
    // The mark is the only picture of the agent, so it is spoken too.
    if reads.name != agent {
        reads = reads.of(agent);
    }
    if let Some((_, _, label, hot)) = level(reasoning) {
        let color = if hot {
            theme::accent_strong()
        } else {
            theme::text_faint()
        };
        reads = reads.then(label, color);
    }
    let button = trigger_as(
        ui,
        Leading::Mark(provider_mark(&settings.provider)),
        reads,
        Some(super::MODEL_LABEL_WIDTH),
        true,
    );
    let open = Popup::is_id_open(ui.ctx(), popover_id(&button));
    match model.models(&settings.provider) {
        _ if open => button,
        Some(ModelCatalog::Failed(error)) => button.on_hover_text(format!("{agent}\n{error}")),
        _ => button.on_hover_text(agent),
    }
}

/// The models worth showing at once, and the way to the rest.
fn models(ui: &mut Ui, model: &AppModel, settings: &TurnSettings, output: &mut ComposerOutput) {
    let catalog = model.models(&settings.provider);
    let all: Vec<&ModelOption> = match catalog {
        Some(ModelCatalog::Ready(models)) => models
            .iter()
            .filter(|option| !option.id.is_empty())
            .collect(),
        _ => vec![],
    };
    match catalog {
        Some(ModelCatalog::Loading) => return note(ui, "Loading models…"),
        Some(ModelCatalog::Failed(error)) => return note(ui, error),
        _ if all.is_empty() => {
            return note(
                ui,
                &format!(
                    "{} chooses its own model.",
                    agent_name(model, &settings.provider)
                ),
            );
        }
        _ => {}
    }
    // Without a default in the catalog, leaving the choice to the agent needs
    // a row of its own.
    if !all.iter().any(|option| option.is_default)
        && row(ui, Row::new("Default model", "", settings.model.is_none())).clicked()
    {
        pick(ui, settings, None, output);
    }
    let chosen = |option: &ModelOption| match &settings.model {
        Some(id) => &option.id == id,
        None => option.is_default,
    };
    let mut featured: Vec<&ModelOption> = all.iter().copied().take(FEATURED).collect();
    // What is running never hides behind "More models".
    if let Some(running) = all.iter().copied().find(|option| chosen(option))
        && !featured.iter().any(|option| option.id == running.id)
    {
        featured.pop();
        featured.push(running);
    }
    for option in &featured {
        if model_row(ui, option, chosen(option)).clicked() {
            pick_model(ui, settings, option, output);
        }
    }
    if all.len() > featured.len() {
        let rest: Vec<&ModelOption> = all
            .iter()
            .copied()
            .filter(|option| !featured.iter().any(|shown| shown.id == option.id))
            .collect();
        let more = row(ui, Row::new("More models", "", false).opens(""));
        let mut picked = None;
        SubMenu::new()
            .config(MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside))
            .show(ui, &more, |ui| picked = more_models(ui, &rest));
        if let Some(option) = picked {
            pick_model(ui, settings, option, output);
        }
    }
}

/// Picking the default leaves the thread following it rather than pinning it.
fn pick_model(ui: &Ui, settings: &TurnSettings, option: &ModelOption, output: &mut ComposerOutput) {
    let choice = (!option.is_default).then(|| option.id.clone());
    pick(ui, settings, choice, output);
}

fn pick(ui: &Ui, settings: &TurnSettings, choice: Option<String>, output: &mut ComposerOutput) {
    // Picking what is already chosen changes nothing.
    if settings.model != choice {
        output.change = Some(SettingChange::Model(choice));
    }
    Popup::close_all(ui.ctx());
}

/// The models that did not fit, searchable once there are many.
fn more_models<'a>(ui: &mut Ui, models: &[&'a ModelOption]) -> Option<&'a ModelOption> {
    ui.set_width(WIDTH);
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let query_id = egui::Id::unique(QUERY);
    let mut query = ui
        .data(|data| data.get_temp::<String>(query_id))
        .unwrap_or_default();
    if models.len() > SEARCHABLE {
        super::model_search(ui, &mut query, false);
        ui.add_space(4.0);
    }
    let needle = query.trim().to_lowercase();
    ui.data_mut(|data| data.insert_temp(query_id, query));
    let matches: Vec<&ModelOption> = models
        .iter()
        .copied()
        .filter(|option| {
            needle.is_empty()
                || option.name.to_lowercase().contains(&needle)
                || option.id.to_lowercase().contains(&needle)
        })
        .collect();
    if matches.is_empty() {
        note(ui, "No matching models");
        return None;
    }
    // Rows are one height within a list, so a long catalog only draws what
    // shows.
    let height = if matches.iter().any(|option| !option.description.is_empty()) {
        TALL
    } else {
        SHORT
    };
    let mut picked = None;
    egui::ScrollArea::vertical()
        .max_height((height * 6.0).min(ui.ctx().content_rect().height() - 120.0))
        .show_rows(ui, height, matches.len(), |ui, visible| {
            for option in &matches[visible] {
                let row_model = Row {
                    height,
                    ..Row::new(&option.name, &option.description, false)
                };
                if row(ui, row_model).clicked() {
                    picked = Some(*option);
                }
            }
        });
    picked
}

fn model_row(ui: &mut Ui, option: &ModelOption, selected: bool) -> Response {
    let mut content = Row::new(&option.name, &option.description, selected);
    content.tag = option.is_default.then_some("Default");
    row(ui, content)
}

/// The reasoning brain, the level the thread runs at, and the slider beside.
fn effort_row(
    ui: &mut Ui,
    reasoning: &Reasoning<'_>,
    motion: theme::Motion,
    output: &mut ComposerOutput,
) {
    let value = match reasoning {
        Reasoning::None => return,
        Reasoning::Loading => "Loading…",
        Reasoning::Unavailable(_) => "Unavailable",
        Reasoning::Levels(..) => level(reasoning).map_or("Model default", |(.., label, _)| label),
    };
    let filled = level(reasoning).map_or(0.0, |(index, count, ..)| super::brain_fill(index, count));
    let mut content = Row::new("Effort", "", false).opens(value);
    content.brain = Some(filled);
    let response = row(ui, content);
    match reasoning {
        Reasoning::Levels(levels, selection) => {
            SubMenu::new()
                .config(MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside))
                .show(ui, &response, |ui| {
                    if let Some(change) = effort::popover(ui, levels, selection, motion) {
                        output.change = Some(SettingChange::Effort(change));
                    }
                });
        }
        Reasoning::Unavailable(error) => {
            response.on_hover_text(*error);
        }
        _ => {}
    }
}

/// The agent the thread runs on, and the others beside.
fn agent_row(ui: &mut Ui, model: &AppModel, settings: &TurnSettings, output: &mut ComposerOutput) {
    let name = agent_name(model, &settings.provider);
    let response = row(ui, Row::new("Agent", "", false).opens(name));
    SubMenu::new()
        .config(MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside))
        .show(ui, &response, |ui| {
            ui.set_width(220.0);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let room = ui.ctx().content_rect().height() - 120.0;
            egui::ScrollArea::vertical()
                .max_height(room.min(SHORT * 9.0))
                .show(ui, |ui| {
                    for provider in &model.providers {
                        let selected = provider.instance_id == settings.provider;
                        let mut content = Row::new(&provider.display_name, "", selected);
                        content.mark = Some(provider_mark(&provider.instance_id));
                        // The menu stays open, so the new agent's models can
                        // be chosen from where it was picked.
                        if row(ui, content).clicked() && !selected {
                            forget_query(ui);
                            output.change = Some(SettingChange::Provider {
                                id: provider.instance_id.clone(),
                                model: None,
                            });
                        }
                    }
                });
        });
}

struct Row<'a> {
    title: &'a str,
    detail: &'a str,
    /// A quiet chip after the title.
    tag: Option<&'a str>,
    selected: bool,
    /// Opens a side menu, showing this value before the chevron.
    value: Option<&'a str>,
    mark: Option<PickerMark>,
    brain: Option<f32>,
    height: f32,
}

impl<'a> Row<'a> {
    fn new(title: &'a str, detail: &'a str, selected: bool) -> Self {
        Self {
            title,
            detail,
            tag: None,
            selected,
            value: None,
            mark: None,
            brain: None,
            height: if detail.is_empty() { SHORT } else { TALL },
        }
    }

    fn opens(mut self, value: &'a str) -> Self {
        self.value = Some(value);
        self
    }
}

fn row(ui: &mut Ui, content: Row<'_>) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), content.height), Sense::click());
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            content.selected,
            content.title,
        );
        info.current_text_value = content
            .value
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        info
    });
    let hover = widgets::ease(
        ui,
        response.id.with("hover"),
        response.hovered() || response.has_focus(),
    );
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS),
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let mut left = rect.left() + INSET;
    let icon = |x: f32| {
        Rect::from_center_size(
            pos2(x + widgets::ICON_INLINE / 2.0, rect.center().y),
            Vec2::splat(widgets::ICON_INLINE),
        )
    };
    if let Some(mark) = content.mark {
        mark.paint_quiet(ui, icon(left), theme::text_muted());
        left += widgets::ICON_INLINE + 10.0;
    }
    // The right edge: a check, or a value and the chevron to more.
    let mut right = rect.right() - INSET;
    if content.value.is_some() {
        widgets::paint_icon(
            ui,
            icon(right - widgets::ICON_INLINE),
            Icon::ChevronRight,
            theme::text_faint(),
        );
        right -= widgets::ICON_INLINE + 6.0;
    } else if content.selected {
        widgets::paint_icon(
            ui,
            icon(right - widgets::ICON_INLINE),
            Icon::Check,
            theme::accent_strong(),
        );
        right -= widgets::ICON_INLINE + 10.0;
    }
    if let Some(value) = content.value {
        let galley = widgets::single_line(
            ui,
            value,
            theme::body(12.5),
            theme::text_faint(),
            (right - left) * 0.6,
        );
        right -= galley.size().x;
        ui.painter().galley(
            pos2(right, rect.center().y - galley.size().y / 2.0),
            galley,
            theme::text_faint(),
        );
        right -= 10.0;
        // Beside its value, so the titles stay in one column.
        if let Some(filled) = content.brain {
            right -= widgets::ICON_INLINE;
            super::paint_brain(ui, icon(right), filled, theme::text_muted());
            right -= 8.0;
        }
    }

    let title = widgets::single_line(
        ui,
        content.title,
        theme::medium(13.0),
        theme::text_strong(),
        right - left,
    );
    let mut elided = title.elided;
    let detail = (!content.detail.is_empty()).then(|| {
        widgets::single_line(
            ui,
            content.detail,
            theme::body(12.0),
            theme::text_faint(),
            right - left,
        )
    });
    let block = title.size().y + detail.as_ref().map_or(0.0, |galley| galley.size().y + 2.0);
    let top = (rect.center().y - block / 2.0).round();
    let after = left + title.size().x;
    let under = top + title.size().y + 2.0;
    ui.painter()
        .galley(pos2(left, top), title, theme::text_strong());
    if let Some(tag) = content.tag {
        let galley = widgets::single_line(ui, tag, theme::medium(10.5), theme::text_muted(), 60.0);
        let chip = Rect::from_min_size(
            pos2(after + 8.0, top + 1.0),
            vec2(galley.size().x + 12.0, galley.size().y + 2.0),
        );
        if chip.right() <= right {
            ui.painter()
                .rect_filled(chip, CornerRadius::same(4), theme::surface_hover());
            ui.painter().galley(
                chip.center() - galley.size() / 2.0,
                galley,
                theme::text_muted(),
            );
        }
    }
    if let Some(detail) = detail {
        elided |= detail.elided;
        ui.painter()
            .galley(pos2(left, under), detail, theme::text_faint());
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if elided {
        response
            .clone()
            .on_hover_text(if content.detail.is_empty() {
                content.title.to_owned()
            } else {
                format!("{}\n{}", content.title, content.detail)
            });
    }
    response
}

fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
    ui.painter().hline(
        rect.x_range().shrink(INSET),
        rect.center().y,
        Stroke::new(1.0, theme::border()),
    );
}

/// A quiet sentence where models would be.
fn note(ui: &mut Ui, text: &str) {
    let width = ui.available_width();
    let galley = ui.painter().layout(
        text.to_owned(),
        theme::body(12.5),
        theme::text_muted(),
        width - INSET * 2.0,
    );
    let (rect, _) = ui.allocate_exact_size(vec2(width, galley.size().y + 18.0), Sense::hover());
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(INSET, 9.0))));
    child.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(theme::body(12.5))
                .color(theme::text_muted()),
        )
        .wrap(),
    );
}
