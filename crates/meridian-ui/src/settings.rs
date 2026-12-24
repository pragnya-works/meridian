mod editor;
#[cfg(test)]
mod tests;
mod theme_card;
mod themes;
mod updates;

use crate::agents::AgentsUi;
use crate::appearance::{Appearance, CustomTheme};
use crate::client::{ClientCommand, ClientUpdate};
use crate::theme::{self, Palette};
use crate::update::Updates;
use crate::widgets::{self, Icon};
use editor::{Editor, EditorAction, editor_page};
use egui::{
    Align, Context, LayerId, Layout, Rect, Response, RichText, Sense, Stroke, Theme, Ui, UiBuilder,
    Vec2, pos2, vec2,
};
use themes::theme_page;
use updates::{scrolled, updates_page};

const MAX_WIDTH: f32 = 880.0;
const NAV_WIDTH: f32 = 136.0;
const NAV_GAP: f32 = 20.0;
const NAV_HEIGHT: f32 = 3.0 * 32.0 + 2.0 * 4.0;
const UPDATE_WIDTH: f32 = 380.0;
const SPRING: f32 = 22.0;
const PAGE_FADE: f64 = 0.2;
const GAP: f32 = 12.0;
const COLUMNS: usize = 3;
const LABEL_ROW: f32 = 32.0;
const SWATCH: f32 = 16.0;
const COLOR_ROW: f32 = 36.0;
const RING_ROOM: f32 = 4.0;
const NAME_LIMIT: usize = 40;

pub(crate) struct Settings {
    page: Page,
    editor: Option<Editor>,
    agents: AgentsUi,
    agents_started: bool,
    natural: [Option<f32>; 3],
    goal: Option<f32>,
    width: Spring,
    height: Spring,
    bounds: Vec2,
    passes: u8,
    layer: Option<LayerId>,
    chrome: Option<Vec2>,
    switched_at: Option<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Theme,
    Agents,
    Updates,
}

impl Page {
    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Default)]
struct Spring {
    value: f32,
    velocity: f32,
    time: Option<f64>,
}

impl Spring {
    fn follow(&mut self, context: &Context, target: f32, snap: bool) -> f32 {
        let (time, dt) = context.input(|input| (input.time, input.stable_dt.min(0.25)));
        match self.time {
            Some(last) if last == time && !snap => return self.value,
            Some(_) if !snap => {
                let offset = self.value - target;
                let carry = self.velocity + SPRING * offset;
                let decay = (-SPRING * dt).exp();
                self.value = target + (offset + carry * dt) * decay;
                self.velocity = (self.velocity - SPRING * carry * dt) * decay;
            }
            _ => self.value = target,
        }
        self.time = Some(time);
        if (self.value - target).abs() < 0.25 && self.velocity.abs() < 4.0 {
            self.value = target;
            self.velocity = 0.0;
        } else {
            context.request_repaint();
        }
        let pixels = context.pixels_per_point();
        (self.value * pixels).round() / pixels
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new(Page::Theme)
    }
}

#[derive(Default)]
pub(crate) struct Outcome {
    pub close: bool,
    pub changed: bool,
    pub commands: Vec<ClientCommand>,
}

impl Settings {
    fn new(page: Page) -> Self {
        Self {
            page,
            editor: None,
            agents: AgentsUi::loading(),
            agents_started: false,
            natural: [None; 3],
            goal: None,
            width: Spring::default(),
            height: Spring::default(),
            bounds: Vec2::ZERO,
            passes: 0,
            layer: None,
            chrome: None,
            switched_at: None,
        }
    }

    fn target(&mut self, bounds: Vec2) -> Vec2 {
        let width = match self.page {
            Page::Updates => (NAV_WIDTH + NAV_GAP + UPDATE_WIDTH).min(bounds.x),
            Page::Theme | Page::Agents => bounds.x,
        };
        let goal = self.natural[self.page.index()]
            .or(self.goal)
            .unwrap_or(bounds.y)
            .clamp(NAV_HEIGHT.min(bounds.y), bounds.y);
        self.goal = Some(goal);
        vec2(width, goal)
    }

    pub(crate) fn agents() -> Self {
        Self::new(Page::Agents)
    }

    pub(crate) fn apply(&mut self, update: &ClientUpdate) -> Option<ClientCommand> {
        if !self.agents_started {
            return None;
        }
        if matches!(update, ClientUpdate::Connected) {
            self.agents.on_connected();
            Some(ClientCommand::ReloadAgents)
        } else {
            self.agents.apply(update);
            None
        }
    }

    pub fn preview(&self) -> Option<Palette> {
        self.editor
            .as_ref()
            .map(|editor| theme::derive(editor.seed()))
    }

    pub fn show(
        &mut self,
        context: &Context,
        appearance: &mut Appearance,
        mode: Theme,
        connected: bool,
        updates: &mut Updates,
    ) -> Outcome {
        let mut outcome = Outcome::default();
        let before = appearance.clone();
        let bounds = vec2(
            (context.content_rect().width() - 96.0).min(MAX_WIDTH),
            (context.content_rect().height() - 180.0).max(160.0),
        );
        let height = bounds.y;
        let snap = self.passes < 2 || self.bounds != bounds;
        self.passes = self.passes.saturating_add(1);
        self.bounds = bounds;
        let pages = self.editor.is_none();
        let (size, target) = if pages {
            let target = self.target(bounds);
            let size = vec2(
                self.width.follow(context, target.x, snap),
                self.height.follow(context, target.y, snap),
            );
            if let (Some(layer), Some(chrome)) = (self.layer, self.chrome) {
                widgets::presize_area(context, layer, size + chrome);
            }
            (size, target)
        } else {
            (bounds, bounds)
        };
        let modal = widgets::dialog("settings").show(context, |ui| {
            ui.set_width(size.x);
            if self.editor.is_none() {
                if widgets::dialog_header(ui, Icon::Gear, "Settings", "Close settings", true) {
                    outcome.close = true;
                }
                ui.add_space(16.0);
                self.pages(
                    ui,
                    appearance,
                    mode,
                    connected,
                    size,
                    target,
                    &mut outcome.commands,
                    updates,
                );
            } else {
                let editor = self.editor.as_mut().expect("the editor is open");
                let title = if editor.id.is_some() {
                    "Edit theme"
                } else {
                    "New theme"
                };
                let action = editor_page(ui, editor, title, height);
                match action {
                    None => {}
                    Some(EditorAction::Close) => outcome.close = true,
                    Some(EditorAction::Back) => self.editor = None,
                    Some(EditorAction::Save) => {
                        let editor = self.editor.take().expect("the editor is open");
                        let new = editor.id.is_none();
                        let id = editor.id.unwrap_or_else(|| appearance.new_custom_id());
                        if new {
                            appearance.assign(&id, None);
                        }
                        appearance.save_custom(CustomTheme {
                            id,
                            name: editor.name.trim().to_owned(),
                            light: editor.light,
                            dark: editor.dark,
                        });
                    }
                    Some(EditorAction::Delete) => {
                        if let Some(id) = self.editor.take().and_then(|editor| editor.id) {
                            appearance.delete_custom(&id);
                        }
                    }
                }
            }
        });
        self.layer = Some(modal.response.layer_id);
        if pages && self.editor.is_none() {
            self.chrome = Some(modal.response.rect.size() - size);
        }
        if modal.should_close() {
            match &self.editor {
                Some(editor) if editor.dirty() => {}
                Some(_) => self.editor = None,
                None => outcome.close = true,
            }
        }
        if outcome.close {
            self.editor = None;
        }
        outcome.changed = *appearance != before;
        outcome
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the settings pager threads independent UI state, command sinks, and animation geometry through one layout pass"
    )]
    fn pages(
        &mut self,
        ui: &mut Ui,
        appearance: &mut Appearance,
        mode: Theme,
        connected: bool,
        size: Vec2,
        target: Vec2,
        commands: &mut Vec<ClientCommand>,
        updates: &mut Updates,
    ) {
        let region = Rect::from_min_size(ui.cursor().min, size);
        let mut page = self.page;
        let mut rail = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(region.min, vec2(NAV_WIDTH, size.y)))
                .layout(Layout::top_down(Align::Min)),
        );
        rail.set_width(NAV_WIDTH);
        rail.spacing_mut().item_spacing = Vec2::ZERO;
        for (icon, label, section) in [
            (Icon::Palette, "Theme", Page::Theme),
            (Icon::Bot, "Agents", Page::Agents),
            (Icon::Download, "Updates", Page::Updates),
        ] {
            if section != Page::Theme {
                rail.add_space(4.0);
            }
            if section_row(&mut rail, icon, label, page == section).clicked() {
                page = section;
            }
        }

        let now = ui.input(|input| input.time);
        let mut target = target;
        if page != self.page {
            self.page = page;
            self.switched_at = Some(now);
            target = self.target(self.bounds);
        }
        let shown = self
            .switched_at
            .map_or(1.0, |at| ((now - at) / PAGE_FADE).clamp(0.0, 1.0) as f32);
        if shown < 1.0 {
            ui.ctx().request_repaint();
        }

        let left = region.left() + NAV_WIDTH + NAV_GAP;
        let content_width = (target.x - NAV_WIDTH - NAV_GAP).max(0.0);
        let mut content = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    pos2(left, region.top()),
                    vec2(content_width, target.y),
                ))
                .layout(Layout::top_down(Align::Min)),
        );
        content.set_clip_rect(
            Rect::from_min_max(pos2(left, region.top()), region.max)
                .expand2(vec2(RING_ROOM, 0.0))
                .intersect(ui.clip_rect()),
        );
        content.multiply_opacity(1.0 - (1.0 - shown).powi(3));
        content.set_width(content_width);
        content.spacing_mut().item_spacing = Vec2::ZERO;
        let natural = match page {
            Page::Theme => Some(scrolled(&mut content, target.y, |ui| {
                if let Some(editor) = theme_page(ui, appearance, mode) {
                    self.editor = Some(editor);
                }
            })),
            Page::Agents => {
                if !self.agents_started {
                    self.agents_started = true;
                    if connected {
                        commands.push(ClientCommand::ReloadAgents);
                    } else {
                        self.agents.apply(&ClientUpdate::Disconnected);
                    }
                }
                commands.extend(self.agents.show(&mut content, connected));
                self.agents.natural_height()
            }
            Page::Updates => Some(updates_page(&mut content, updates)),
        };
        if natural.is_some() {
            self.natural[page.index()] = natural;
        }

        ui.painter().vline(
            region.left() + NAV_WIDTH + NAV_GAP / 2.0,
            region.y_range(),
            Stroke::new(1.0, theme::border()),
        );
        ui.advance_cursor_after_rect(region);
    }
}

fn section_row(ui: &mut Ui, icon: Icon, label: &str, selected: bool) -> Response {
    widgets::row(ui, selected, 32.0, label, |ui, hovered| {
        let color = if selected || hovered {
            theme::text_strong()
        } else {
            theme::text_muted()
        };
        widgets::icon(ui, icon, widgets::ICON_INLINE, color);
        ui.add_space(8.0);
        ui.label(RichText::new(label).font(theme::medium(13.0)).color(color));
    })
    .0
}

fn heading(ui: &mut Ui, title: &str, detail: &str) {
    ui.label(
        RichText::new(title)
            .font(theme::medium(14.0))
            .color(theme::text_strong()),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(detail)
            .font(theme::body(12.5))
            .color(theme::text_muted()),
    );
    ui.add_space(12.0);
}

fn caption(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::medium(12.0))
            .color(theme::text_faint()),
    );
    ui.add_space(8.0);
}

fn grid(ui: &mut Ui, count: usize, aspect: f32) -> Vec<Rect> {
    let width = ui.available_width();
    let tile = ((width - GAP * (COLUMNS - 1) as f32) / COLUMNS as f32).floor();
    let height = (tile * aspect).round() + LABEL_ROW;
    let mut rects = Vec::with_capacity(count);
    for row in 0..count.div_ceil(COLUMNS) {
        if row > 0 {
            ui.add_space(GAP);
        }
        let (line, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        for column in 0..COLUMNS.min(count - row * COLUMNS) {
            rects.push(Rect::from_min_size(
                pos2(line.left() + column as f32 * (tile + GAP), line.top()),
                vec2(tile, height),
            ));
        }
    }
    rects
}
