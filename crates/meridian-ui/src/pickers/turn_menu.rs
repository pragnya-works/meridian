mod row;

use super::trigger::{Shown, popover, popover_id, trigger_as};
use super::{Leading, agent_name, provider_mark};
use crate::composer::{ComposerOutput, SettingChange, TurnSettings};
use crate::model::{AppModel, ModelCatalog};
use crate::{effort, theme, widgets};
use egui::containers::menu::{MenuConfig, SubMenu};
use egui::{Margin, Popup, PopupCloseBehavior, RectAlign, Response, Ui, Vec2};
use meridian_provider::ModelOption;
use row::{Row, note, row, rule};

const WIDTH: f32 = 340.0;
const PAD: i8 = 6;
const TALL: f32 = 48.0;
const SHORT: f32 = 32.0;
const INSET: f32 = 10.0;
const FEATURED: usize = 4;
const SEARCHABLE: usize = 8;
const QUERY: &str = "turn-menu-search";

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

fn current<'a>(models: &'a [ModelOption], pinned: Option<&str>) -> Option<&'a ModelOption> {
    match pinned {
        Some(id) => models.iter().find(|option| option.id == id),
        None => models.iter().find(|option| option.is_default),
    }
}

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
        Some(ModelCatalog::Loading) => Shown::spoken(agent, "Loading models…"),
        Some(ModelCatalog::Failed(_)) => Shown::spoken(agent, "Default model"),
        _ => Shown::named(agent),
    };
    reads.color = None;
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

fn pick_model(ui: &Ui, settings: &TurnSettings, option: &ModelOption, output: &mut ComposerOutput) {
    let choice = (!option.is_default).then(|| option.id.clone());
    pick(ui, settings, choice, output);
}

fn pick(ui: &Ui, settings: &TurnSettings, choice: Option<String>, output: &mut ComposerOutput) {
    if settings.model != choice {
        output.change = Some(SettingChange::Model(choice));
    }
    Popup::close_all(ui.ctx());
}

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
