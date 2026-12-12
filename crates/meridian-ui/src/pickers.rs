//! The composer's pickers and the menus they open. Inside the box sit the
//! agent, model and reasoning effort; the row under it holds access mode and
//! the plan and worktree toggles.

use crate::composer::{ComposerOutput, SettingChange, TurnSettings};
use crate::effort;
use crate::model::{AppModel, ModelCatalog};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Color32, CornerRadius, Frame, Margin, Popup, PopupCloseBehavior, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use meridian_core::domain::{InteractionMode, RuntimeMode, Thread};

/// Widest a picker label grows before it is cut short.
const LABEL_WIDTH: f32 = 132.0;
/// Model names are the longest labels and the ones most worth reading.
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

    /// Like [`Self::paint`], with branded art tinted too: a mark beside a
    /// title stays quiet, and stays visible on light surfaces.
    fn paint_quiet(self, ui: &Ui, rect: Rect, color: Color32) {
        match self {
            Self::Glyph(icon) => widgets::paint_icon(ui, rect, icon, color),
            Self::Logo(source) => egui::Image::new(source)
                .tint(color)
                .paint_at(ui, rect.shrink(1.0)),
        }
    }
}

/// The mark of the agent a thread belongs to, named on hover and to screen
/// readers, along with the next agent when the two differ.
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

/// What sits in front of a picker's label.
enum Leading {
    None,
    Mark(PickerMark),
    /// A mark drawn in the warning color whatever the trigger's state.
    Caution(PickerMark),
    /// The reasoning brain, filled from the bottom to this share of it.
    Brain(f32),
}

impl Leading {
    fn width(&self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Mark(_) | Self::Caution(_) | Self::Brain(_) => widgets::ICON_INLINE + 6.0,
        }
    }

    fn paint(self, ui: &mut Ui, rect: Rect, color: Color32) {
        match self {
            Self::Brain(filled) => paint_brain(ui, rect, filled, color),
            Self::None => {}
            Self::Mark(mark) => mark.paint(ui, rect, color),
            Self::Caution(mark) => mark.paint(ui, rect, theme::warning()),
        }
    }
}

/// The share of the brain that `index` of `count` levels fills. The lowest
/// level still fills enough to read as on.
fn brain_fill(index: usize, count: usize) -> f32 {
    const LOWEST: f32 = 0.4;
    if count < 2 {
        return 1.0;
    }
    LOWEST + (1.0 - LOWEST) * index as f32 / (count - 1) as f32
}

/// The mark the timeline puts on reasoning, here filling with the level: a
/// faint brain with its lower part inked over.
fn paint_brain(ui: &mut Ui, rect: Rect, filled: f32, color: Color32) {
    let filled = ui
        .ctx()
        .animate_value_with_time(ui.scope_id().with("brain-fill"), filled, 0.25);
    widgets::paint_icon(ui, rect, Icon::Brain, color.gamma_multiply(0.35));
    if filled <= 0.0 {
        return;
    }
    // The drawing stops short of its box, so measure the fill on the drawing.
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

pub(crate) fn popover_id(button: &Response) -> egui::Id {
    Popup::default_response_id(button)
}

/// A menu anchored to a picker. It fades in through egui's area fade and
/// rises a few points toward its button while it does.
pub(crate) fn popover<'a>(button: &Response) -> Popup<'a> {
    let id = popover_id(button);
    let open = Popup::is_id_open(&button.ctx, id);
    let rise = button
        .ctx
        .animate_bool_with_time(id.with("rise"), open, 0.18);
    let rise = 1.0 - (1.0 - rise).powi(3);
    Popup::menu(button)
        .frame(widgets::menu_frame())
        .gap(6.0 + 6.0 * (1.0 - rise))
}

/// Borderless toolbar picker: a leading mark, its label and a chevron that
/// turns over while the menu is open.
fn trigger(ui: &mut Ui, leading: Leading, label: &str, enabled: bool) -> Response {
    trigger_with(ui, leading, label, Some(LABEL_WIDTH), enabled)
}

/// [`trigger`] with its own label width. `None` draws the mark alone and
/// leaves the label to the accessible name and the hover text.
fn trigger_with(
    ui: &mut Ui,
    leading: Leading,
    label: &str,
    label_width: Option<f32>,
    enabled: bool,
) -> Response {
    trigger_as(ui, leading, Shown::named(label), label_width, enabled)
}

/// What a trigger reads, and how it is spoken.
struct Shown<'a> {
    name: &'a str,
    text: &'a str,
    color: Option<Color32>,
}

impl<'a> Shown<'a> {
    fn named(label: &'a str) -> Self {
        Self {
            name: label,
            text: label,
            color: None,
        }
    }

    /// A value nobody chose: it shows quietly, the control keeps the name of
    /// the choice and speaks the value alongside.
    fn inherited(name: &'a str, value: &'a str) -> Self {
        Self {
            name,
            text: value,
            color: Some(theme::text_faint()),
        }
    }
}

fn trigger_as(
    ui: &mut Ui,
    leading: Leading,
    reads: Shown<'_>,
    label_width: Option<f32>,
    enabled: bool,
) -> Response {
    let label = reads.name;
    let base = reads.color.unwrap_or(if enabled {
        theme::text_muted()
    } else {
        theme::text_faint()
    });
    let shown = label_width.map_or("", |_| reads.text);
    let galley = widgets::single_line(
        ui,
        shown,
        theme::medium(12.5),
        base,
        label_width.unwrap_or(0.0),
    );
    let elided = galley.elided || label_width.is_none();
    const PADDING: f32 = 8.0;
    const GAP: f32 = 6.0;
    let trailing = if enabled {
        GAP + widgets::ICON_INDICATOR
    } else {
        0.0
    };
    // A mark on its own has no label to keep its distance from.
    let leading_width = if label_width.is_some() {
        leading.width()
    } else {
        widgets::ICON_INLINE
    };
    let width = galley.size().x + leading_width + PADDING * 2.0 + trailing;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, TRIGGER_HEIGHT), sense);
    response.widget_info(|| {
        let mut info =
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled() && enabled, label);
        if reads.text != label {
            info.current_text_value = Some(reads.text.to_owned());
        }
        info
    });
    let open = enabled && Popup::is_id_open(ui.ctx(), popover_id(&response));
    let hover = widgets::ease(ui, response.id.with("hover"), enabled && response.hovered());
    let turned = widgets::ease(ui, response.id.with("open"), open);
    let lit = hover.max(turned);
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS),
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), lit),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let color = base.lerp_to_gamma(theme::text_strong(), lit);
    let mut x = rect.left() + PADDING;
    leading.paint(
        ui,
        Rect::from_min_size(
            pos2(x, rect.center().y - widgets::ICON_INLINE / 2.0),
            Vec2::splat(widgets::ICON_INLINE),
        ),
        color,
    );
    x += leading_width;
    let text_size = galley.size();
    ui.painter()
        .galley(pos2(x, rect.center().y - text_size.y / 2.0), galley, color);
    if enabled {
        let chevron = Rect::from_center_size(
            pos2(
                rect.right() - PADDING - widgets::ICON_INDICATOR / 2.0,
                rect.center().y,
            ),
            Vec2::splat(widgets::ICON_INDICATOR),
        );
        widgets::icon_image(Icon::ChevronDown)
            .tint(color)
            .rotate(std::f32::consts::PI * turned, Vec2::splat(0.5))
            .paint_at(ui, chevron);
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    if elided {
        response.on_hover_text(reads.text)
    } else {
        response
    }
}

/// One choice in a picker menu.
pub(crate) struct Choice<'a> {
    pub selected: bool,
    pub title: &'a str,
    pub detail: Option<&'a str>,
    pub mark: Option<(PickerMark, Color32)>,
    /// Part of the title to emphasise, such as a search match.
    pub highlight: Option<&'a str>,
}

impl<'a> Choice<'a> {
    pub fn new(selected: bool, title: &'a str) -> Self {
        Self {
            selected,
            title,
            detail: None,
            mark: None,
            highlight: None,
        }
    }
}

pub(crate) const CHOICE_HEIGHT: f32 = 32.0;
const CHOICE_DETAIL_HEIGHT: f32 = 48.0;

/// Draws one menu row: an optional mark, the title over its description,
/// and a check on the right when it is the current choice.
pub(crate) fn choice(ui: &mut Ui, choice: Choice<'_>) -> bool {
    let height = if choice.detail.is_some() {
        CHOICE_DETAIL_HEIGHT
    } else {
        CHOICE_HEIGHT
    };
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            choice.selected,
            choice.title,
        )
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
    let painter = ui.painter().with_clip_rect(rect);
    let mut text_x = rect.left() + 10.0;
    let Choice {
        selected,
        title,
        detail,
        mark,
        highlight,
    } = choice;
    if let Some((mark, color)) = mark {
        mark.paint(
            ui,
            Rect::from_center_size(
                pos2(rect.left() + 10.0 + 8.0, rect.center().y),
                Vec2::splat(widgets::ICON_TOOLBAR),
            ),
            color,
        );
        text_x += 16.0 + 10.0;
    }
    let check_width = 12.0 + widgets::ICON_INLINE + 8.0;
    let text_width = (rect.right() - text_x - check_width).max(0.0);
    let title_color = if selected {
        theme::text_strong()
    } else {
        theme::text().lerp_to_gamma(theme::text_strong(), hover)
    };
    let galley = title_galley(ui, title, highlight, title_color, text_width);
    let mut elided = galley.elided;
    let title_y = if detail.is_some() {
        rect.top() + 9.0
    } else {
        rect.center().y - galley.size().y / 2.0
    };
    painter.galley(pos2(text_x, title_y), galley, title_color);
    if let Some(detail) = detail {
        let galley = widgets::single_line(
            ui,
            detail,
            theme::body(12.0),
            theme::text_faint(),
            text_width,
        );
        elided |= galley.elided;
        painter.galley(
            pos2(text_x, rect.bottom() - 9.0 - galley.size().y),
            galley,
            theme::text_faint(),
        );
    }
    if selected {
        widgets::paint_icon(
            ui,
            Rect::from_center_size(
                pos2(
                    rect.right() - 12.0 - widgets::ICON_INLINE / 2.0,
                    rect.center().y,
                ),
                Vec2::splat(widgets::ICON_INLINE),
            ),
            Icon::Check,
            theme::accent_strong(),
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if elided {
        response.clone().on_hover_text(match detail {
            Some(detail) => format!("{title}\n{detail}"),
            None => title.to_owned(),
        });
    }
    response.clicked()
}

fn title_galley(
    ui: &Ui,
    title: &str,
    highlight: Option<&str>,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let font = theme::medium(13.0);
    let span = highlight.and_then(|needle| find_ignoring_case(title, needle));
    let Some((start, end)) = span else {
        return widgets::single_line(ui, title, font, color, width);
    };
    let mut job = egui::text::LayoutJob::default();
    let plain = egui::TextFormat::simple(font.clone(), color);
    let mut matched = egui::TextFormat::simple(font, theme::accent_strong());
    matched.underline = Stroke::new(1.0, theme::accent().gamma_multiply(0.6));
    job.append(&title[..start], 0.0, plain.clone());
    job.append(&title[start..end], 0.0, matched);
    job.append(&title[end..], 0.0, plain);
    job.wrap.max_width = width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

/// Byte range of the first case-insensitive match of `needle` in `text`.
fn find_ignoring_case(text: &str, needle: &str) -> Option<(usize, usize)> {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let length = needle.chars().count();
    text.char_indices().find_map(|(start, _)| {
        let rest = &text[start..];
        let end = rest
            .char_indices()
            .nth(length)
            .map_or(rest.len(), |(index, _)| index);
        (rest[..end].to_lowercase() == needle).then_some((start, start + end))
    })
}

/// A quiet label above a group of menu choices.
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

/// Room for a menu above or below its button, whichever is larger.
fn menu_room(ui: &Ui, button: &Response) -> f32 {
    let screen = ui.ctx().content_rect();
    (button.rect.top() - screen.top()).max(screen.bottom() - button.rect.bottom())
}

/// The agent's mark beside its model. The agent is named by the mark, on
/// hover and to screen readers; it spells itself out only when it has no
/// models to stand beside it.
pub(crate) fn agent_and_model(
    ui: &mut Ui,
    model: &AppModel,
    settings: &TurnSettings,
    output: &mut ComposerOutput,
) {
    let agent = agent_name(model, &settings.provider);
    let model_label = model_label(model, settings);
    provider(ui, model, settings, agent, model_label.is_none(), output);
    if model_label.is_some() {
        self::model(ui, model, settings, output);
    }
}

/// What the model picker reads, or `None` when the agent has no models.
fn model_label<'a>(model: &'a AppModel, settings: &'a TurnSettings) -> Option<&'a str> {
    match model.models(&settings.provider)? {
        ModelCatalog::Ready(models) if models.iter().any(|option| !option.id.is_empty()) => {
            Some(selected_model_name(models, settings))
        }
        ModelCatalog::Ready(_) => None,
        ModelCatalog::Loading => Some("Loading models…"),
        ModelCatalog::Failed(_) => Some("Default model"),
    }
}

fn selected_model_name<'a>(
    models: &'a [meridian_provider::ModelOption],
    settings: &'a TurnSettings,
) -> &'a str {
    settings.model.as_ref().map_or("Default model", |id| {
        models
            .iter()
            .find(|option| &option.id == id)
            .map_or(id.as_str(), |option| option.name.as_str())
    })
}

/// The name of the model an unpinned thread will run, when the catalog says.
fn resolved_default<'a>(
    models: &'a [meridian_provider::ModelOption],
    settings: &TurnSettings,
) -> Option<&'a str> {
    if settings.model.is_some() {
        return None;
    }
    models
        .iter()
        .find(|option| option.is_default && !option.id.is_empty())
        .map(|option| option.name.as_str())
}

fn provider(
    ui: &mut Ui,
    model: &AppModel,
    settings: &TurnSettings,
    label: &str,
    named: bool,
    output: &mut ComposerOutput,
) {
    let response = trigger_with(
        ui,
        Leading::Mark(provider_mark(&settings.provider)),
        label,
        named.then_some(LABEL_WIDTH),
        true,
    );
    let room = menu_room(ui, &response);
    popover(&response).width(264.0).show(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        menu_heading(ui, "Agent");
        egui::ScrollArea::vertical()
            .max_height((room - 52.0).clamp(72.0, 336.0))
            .show(ui, |ui| {
                for provider in &model.providers {
                    let selected = provider.instance_id == settings.provider;
                    if choice(
                        ui,
                        Choice {
                            detail: Some(&provider.driver),
                            mark: Some((provider_mark(&provider.instance_id), theme::text_muted())),
                            ..Choice::new(selected, &provider.display_name)
                        },
                    ) && !selected
                    {
                        output.change = Some(SettingChange::Provider(provider.instance_id.clone()));
                    }
                }
            });
    });
}

fn model(ui: &mut Ui, model: &AppModel, settings: &TurnSettings, output: &mut ComposerOutput) {
    let width = Some(MODEL_LABEL_WIDTH);
    match model.models(&settings.provider) {
        Some(ModelCatalog::Ready(models)) if models.iter().any(|option| !option.id.is_empty()) => {
            let response = match resolved_default(models, settings) {
                Some(name) => trigger_as(
                    ui,
                    Leading::None,
                    Shown::inherited("Default model", name),
                    width,
                    true,
                ),
                None => {
                    let label = selected_model_name(models, settings);
                    trigger_with(ui, Leading::None, label, width, true)
                }
            };
            model_menu(ui, &response, models, settings.model.as_deref(), output);
        }
        Some(ModelCatalog::Loading) => {
            trigger_with(ui, Leading::None, "Loading models…", width, false);
        }
        Some(ModelCatalog::Failed(error)) => {
            trigger_with(ui, Leading::None, "Default model", width, false).on_hover_text(error);
        }
        _ => {}
    }
}

fn model_menu(
    ui: &Ui,
    button: &Response,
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
    let room = menu_room(ui, button);
    popover(button)
        .frame(widgets::menu_frame().inner_margin(Margin::same(6)))
        .width(WIDTH)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(WIDTH);
            ui.spacing_mut().item_spacing.y = 0.0;
            let changed = model_search(ui, &mut query, button.clicked());
            ui.add_space(6.0);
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
            if needle.is_empty()
                && choice(
                    ui,
                    Choice {
                        detail: Some("Whatever the agent picks"),
                        ..Choice::new(selected.is_none(), "Default model")
                    },
                )
            {
                output.change = Some(SettingChange::Model(None));
                ui.close();
            }
            if matches.is_empty() {
                no_matches(ui);
            } else {
                if needle.is_empty() {
                    menu_heading(ui, "Models");
                } else {
                    menu_heading(
                        ui,
                        &match matches.len() {
                            1 => "1 match".to_owned(),
                            count => format!("{count} matches"),
                        },
                    );
                }
                let budget = (room - 160.0).clamp(64.0, 320.0);
                let list_height = (budget / CHOICE_HEIGHT).floor() * CHOICE_HEIGHT;
                let mut list = egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .max_height(list_height.max(CHOICE_HEIGHT));
                if button.clicked() || changed {
                    list = list.vertical_scroll_offset(0.0);
                }
                list.show_rows(ui, CHOICE_HEIGHT, matches.len(), |ui, rows| {
                    for model in &matches[rows] {
                        if choice(
                            ui,
                            Choice {
                                highlight: Some(&needle),
                                ..Choice::new(selected == Some(model.id.as_str()), &model.name)
                            },
                        ) {
                            output.change = Some(SettingChange::Model(Some(model.id.clone())));
                            ui.close();
                        }
                    }
                });
            }
            // A search keeps the height the menu opened with. The menu often
            // opens upward from the composer, so a shorter one would pull its
            // search field down under the cursor with every key.
            let height_id = query_id.with("height");
            if needle.is_empty() {
                let height = ui.min_rect().height();
                ui.data_mut(|data| data.insert_temp(height_id, height));
            } else if let Some(height) = ui.data(|data| data.get_temp::<f32>(height_id)) {
                let top = ui.min_rect().top();
                ui.expand_to_include_y(top + height);
            }
            ui.data_mut(|data| data.insert_temp(query_id, query));
        });
}

fn no_matches(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::hover());
    widgets::paint_icon(
        ui,
        Rect::from_center_size(rect.center() - vec2(0.0, 12.0), Vec2::splat(18.0)),
        Icon::Search,
        theme::text_faint(),
    );
    ui.put(
        Rect::from_center_size(rect.center() + vec2(0.0, 14.0), vec2(rect.width(), 20.0)),
        egui::Label::new(
            RichText::new("No matching models")
                .font(theme::body(13.0))
                .color(theme::text_muted()),
        ),
    );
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

pub(crate) fn effort(
    ui: &mut Ui,
    model: &AppModel,
    settings: &TurnSettings,
    motion: theme::Motion,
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
                trigger(ui, Leading::Brain(0.0), "Reasoning unavailable", false)
                    .on_hover_text(error);
                return;
            }
            _ => {
                trigger(ui, Leading::Brain(0.0), "Loading reasoning…", false);
                return;
            }
        }
    }
    let levels = effort::levels(active_model);
    if levels.is_empty() {
        return;
    }
    let choice = effort::Selection::new(&levels, active_model, settings.effort.as_deref());
    let reads = match (choice.explicit, choice.default) {
        (Some(index), _) => Shown {
            color: (effort::heat(index, levels.len()) > 0.0).then(theme::accent_strong),
            ..Shown::named(levels[index].label)
        },
        (None, Some(index)) => Shown::inherited("Reasoning", levels[index].label),
        (None, None) => Shown::named("Reasoning"),
    };
    let shown = choice.explicit.or(choice.default);
    let filled = shown.map_or(0.0, |index| brain_fill(index, levels.len()));
    let response = trigger_as(ui, Leading::Brain(filled), reads, Some(LABEL_WIDTH), true);
    popover(&response)
        .width(effort::POPOVER_WIDTH)
        .frame(widgets::menu_frame().inner_margin(Margin::same(0)))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            if let Some(change) = effort::popover(ui, &levels, &choice, motion) {
                output.change = Some(SettingChange::Effort(change));
            }
        });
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

/// Two-state toolbar control: muted when off, tinted with the accent when on.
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

#[cfg(test)]
mod tests {
    use super::{brain_fill, find_ignoring_case};

    #[test]
    fn matches_ignore_case_and_keep_byte_ranges_on_the_original_text() {
        let title = "Claude Sonnet 4.5";
        assert_eq!(find_ignoring_case(title, "sonnet"), Some((7, 13)));
        assert_eq!(&title[7..13], "Sonnet");
        assert_eq!(find_ignoring_case("Café Model", "é m"), Some((3, 7)));
        assert_eq!(find_ignoring_case(title, "  "), None);
        assert_eq!(find_ignoring_case(title, "opus"), None);
    }

    #[test]
    fn the_brain_fills_from_a_visible_floor_to_full() {
        assert_eq!(brain_fill(0, 7), 0.4);
        assert_eq!(brain_fill(6, 7), 1.0);
        assert!((1..7).all(|level| brain_fill(level, 7) > brain_fill(level - 1, 7)));
        assert_eq!(brain_fill(0, 1), 1.0);
    }
}
