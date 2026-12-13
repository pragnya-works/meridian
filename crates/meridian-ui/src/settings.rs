//! The Settings dialog. Its Theme page picks light, dark or system mode and
//! a theme for each mode, and opens the editor for the user's own themes. Its
//! Agents page turns installed agents on and off. The theme editor paints its
//! draft on the whole app while it is open.

use crate::agents::AgentsUi;
use crate::appearance::{Appearance, CustomTheme, Mode, ThemeChoice};
use crate::client::{ClientCommand, ClientUpdate};
use crate::theme::{self, Palette, Seed};
use crate::update::{self, Updates};
use crate::widgets::{self, ButtonKind, Icon};
use meridian_provider::ProviderDescriptor;

mod usage;
use egui::{
    Align, Align2, Color32, Context, CornerRadius, Frame, Label, LayerId, Layout, Margin, Painter,
    Rect, Response, RichText, Role, Sense, Stroke, StrokeKind, Theme, Ui, UiBuilder, Vec2,
    WidgetInfo, pos2, vec2,
};

const MAX_WIDTH: f32 = 880.0;
const NAV_WIDTH: f32 = 136.0;
const NAV_GAP: f32 = 20.0;
/// The rail's rows set the minimum dialog height.
const NAV_HEIGHT: f32 = Page::COUNT as f32 * 36.0 - 4.0;
/// Width of the Updates card, which the dialog narrows to fit.
const UPDATE_WIDTH: f32 = 380.0;
/// Angular frequency of the springs that resize the dialog, per second.
const SPRING: f32 = 22.0;
/// How long a page takes to fade in after the rail switches to it.
const PAGE_FADE: f64 = 0.2;
const GAP: f32 = 12.0;
const COLUMNS: usize = 3;
const LABEL_ROW: f32 = 32.0;
const SWATCH: f32 = 16.0;
const COLOR_ROW: f32 = 36.0;
/// Room around tiles for the selection ring, so scrolling never clips it.
const RING_ROOM: f32 = 4.0;
const NAME_LIMIT: usize = 40;

pub(crate) struct Settings {
    page: Page,
    editor: Option<Editor>,
    agents: AgentsUi,
    agents_started: bool,
    usage: usage::Page,
    /// Each page's content height as it was last drawn.
    natural: [Option<f32>; Page::COUNT],
    /// The page height the dialog is heading for.
    goal: Option<f32>,
    width: Spring,
    height: Spring,
    /// The largest size the window allows, as of the last pass.
    bounds: Vec2,
    /// Passes drawn, up to the first one that is seen.
    passes: u8,
    /// The dialog's layer, and its frame and header around the pages, so
    /// the next size can be placed before it is drawn.
    layer: Option<LayerId>,
    chrome: Option<Vec2>,
    switched_at: Option<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Theme,
    Agents,
    Usage,
    Updates,
}

impl Page {
    const SECTIONS: [(Icon, &str, Self); 4] = [
        (Icon::Palette, "Theme", Self::Theme),
        (Icon::Robot, "Agents", Self::Agents),
        (Icon::Chart, "Usage", Self::Usage),
        (Icon::Download, "Updates", Self::Updates),
    ];
    const COUNT: usize = Self::SECTIONS.len();

    fn index(self) -> usize {
        self as usize
    }
}

/// A critically damped spring. It takes a new target mid-flight without a
/// kink in its velocity and settles without overshooting, so the dialog
/// glides between sizes however quickly the rail is clicked.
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
            // A pass redone after a discard sees the same moment twice.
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
        // Whole pixels keep the dialog's hairline edge crisp in flight.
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
    /// The appearance changed and should be saved.
    pub changed: bool,
    pub commands: Vec<ClientCommand>,
}

struct Editor {
    /// The custom theme being edited, or `None` for a new one.
    id: Option<String>,
    name: String,
    light: Seed,
    dark: Seed,
    variant: Theme,
    saved: (String, Seed, Seed),
    confirm_delete: bool,
    focus_name: bool,
}

impl Editor {
    fn new(base: ThemeChoice<'_>, variant: Theme) -> Self {
        let name = format!("{} copy", base.name);
        let (light, dark) = (base.seed(Theme::Light), base.seed(Theme::Dark));
        Self {
            id: None,
            saved: (name.clone(), light, dark),
            name,
            light,
            dark,
            variant,
            confirm_delete: false,
            focus_name: true,
        }
    }

    fn edit(theme: &CustomTheme, variant: Theme) -> Self {
        Self {
            id: Some(theme.id.clone()),
            name: theme.name.clone(),
            light: theme.light,
            dark: theme.dark,
            variant,
            saved: (theme.name.clone(), theme.light, theme.dark),
            confirm_delete: false,
            focus_name: false,
        }
    }

    fn seed(&self) -> &Seed {
        match self.variant {
            Theme::Light => &self.light,
            Theme::Dark => &self.dark,
        }
    }

    fn seed_mut(&mut self) -> &mut Seed {
        match self.variant {
            Theme::Light => &mut self.light,
            Theme::Dark => &mut self.dark,
        }
    }

    fn dirty(&self) -> bool {
        (&self.name, self.light, self.dark) != (&self.saved.0, self.saved.1, self.saved.2)
    }

    fn trimmed_name(&self) -> &str {
        self.name.trim()
    }
}

impl Settings {
    fn new(page: Page) -> Self {
        Self {
            page,
            editor: None,
            agents: AgentsUi::loading(),
            agents_started: false,
            usage: usage::Page::default(),
            natural: [None; Page::COUNT],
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

    /// The size the dialog's pages settle at: the Updates card's width, and
    /// each page's own height, within what the window allows.
    fn target(&mut self, bounds: Vec2) -> Vec2 {
        let width = match self.page {
            Page::Updates => (NAV_WIDTH + NAV_GAP + UPDATE_WIDTH).min(bounds.x),
            Page::Usage => (NAV_WIDTH + NAV_GAP + usage::WIDTH).min(bounds.x),
            Page::Theme | Page::Agents => bounds.x,
        };
        // A page not measured yet, such as agents still loading, holds the
        // current height instead of collapsing and springing back.
        let goal = self.natural[self.page.index()]
            .or(self.goal)
            .unwrap_or(bounds.y)
            .clamp(NAV_HEIGHT.min(bounds.y), bounds.y);
        self.goal = Some(goal);
        vec2(width, goal)
    }

    /// Opens the dialog directly on agent management.
    pub(crate) fn agents() -> Self {
        Self::new(Page::Agents)
    }

    /// Folds a server update into the agents page once it has been opened.
    /// Returns the reload a reconnect needs.
    pub(crate) fn apply(&mut self, update: &ClientUpdate) -> Option<ClientCommand> {
        self.usage.apply(update);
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

    /// The palette the app shows while a theme is being edited.
    pub fn preview(&self) -> Option<Palette> {
        self.editor
            .as_ref()
            .map(|editor| theme::derive(editor.seed()))
    }

    /// Draws the dialog. `mode` is the mode on screen outside the editor.
    pub fn show(
        &mut self,
        context: &Context,
        appearance: &mut Appearance,
        mode: Theme,
        connected: bool,
        updates: &mut Updates,
        providers: &[ProviderDescriptor],
    ) -> Outcome {
        let mut outcome = Outcome::default();
        let before = appearance.clone();
        let bounds = vec2(
            (context.content_rect().width() - 96.0).min(MAX_WIDTH),
            (context.content_rect().height() - 180.0).max(160.0),
        );
        let height = bounds.y;
        // The dialog opens at its size, and a window resize carries it along
        // instead of leaving it to catch up.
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
                    providers,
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
            // Escape and clicks outside step back out of the editor, but
            // never throw away unsaved edits.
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

    /// Lays the rail and the current page out at the `target` size and shows
    /// them through a window of the dialog's animated `size`, so a page never
    /// reflows while the dialog glides to it.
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
        providers: &[ProviderDescriptor],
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
        for (icon, label, section) in Page::SECTIONS {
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
            if self.page == Page::Usage {
                self.usage.clear();
            }
            self.page = page;
            self.switched_at = Some(now);
            // The new page lays out at its own size from its first pass.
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
        // Ease out, so the page is readable well before the fade ends.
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
            Page::Usage => Some(scrolled(&mut content, target.y, |ui| {
                commands.extend(self.usage.show(ui, providers, connected));
            })),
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

/// One row in the settings rail.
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

/// The Updates page: what is running, what the updater is doing, and the
/// one action the moment calls for, centered on a card the dialog fits.
/// Returns the height it takes.
fn updates_page(ui: &mut Ui, updates: &mut Updates) -> f32 {
    let version = updates.version_label();
    let status = updates.status();
    let width = ui.available_width().min(UPDATE_WIDTH);
    let frame = Frame::new()
        .fill(theme::surface())
        .stroke(Stroke::new(1.0, theme::border_strong()))
        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
        .inner_margin(Margin::same(24));
    let card = frame
        .show(ui, |ui| {
            ui.set_width(width - frame.total_margin().sum().x);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                widgets::logomark(ui, 40.0);
                ui.add_space(14.0);
                let (title, detail) = update_copy(&status, version.is_some());
                centered_update_line(ui, title, theme::semibold(17.0), theme::text_strong());
                ui.add_space(6.0);
                centered_update_line(ui, &detail, theme::body(13.0), theme::text_muted());
                if let Some(version) = &version {
                    ui.add_space(8.0);
                    centered_update_line(
                        ui,
                        &format!("Version {version}"),
                        theme::body(12.0),
                        theme::text_faint(),
                    );
                    ui.add_space(20.0);
                    update_action(ui, updates, &status);
                }
            });
        })
        .response
        .rect;
    // A hairline top highlight lifts the card off the dialog.
    let inset = f32::from(theme::RADIUS_LG) + 1.0;
    ui.painter().hline(
        card.x_range().shrink(inset),
        card.top() + 1.5,
        Stroke::new(1.0, Color32::from_white_alpha(8)),
    );
    card.height()
}

fn update_copy(status: &update::Status, released: bool) -> (&'static str, String) {
    if !released {
        return (
            "Development build",
            "Updates ship with released builds of Meridian.".into(),
        );
    }
    match status {
        update::Status::Unknown => (
            "Checking for updates",
            "Meridian is looking for the latest release.".into(),
        ),
        update::Status::Current => (
            "You're up to date",
            "This is the latest release of Meridian.".into(),
        ),
        update::Status::Downloading { received, total } => (
            "Downloading update",
            format!(
                "{} of {} downloaded.",
                update::format_bytes(*received),
                update::format_bytes(*total)
            ),
        ),
        update::Status::Ready { version } => (
            "Ready to install",
            format!("Meridian {version} is downloaded, verified and ready."),
        ),
        update::Status::Manual { version } => (
            "Update available",
            format!("Meridian {version} is available."),
        ),
        update::Status::Restarting => (
            "Restarting",
            "Meridian will reopen to finish the update.".into(),
        ),
        update::Status::Failed { stage, message } => (
            "Update failed",
            format!("Something went wrong {stage}: {message}"),
        ),
    }
}

fn centered_update_line(ui: &mut Ui, text: &str, font: egui::FontId, color: Color32) {
    ui.add(
        Label::new(RichText::new(text).font(font).color(color))
            .halign(Align::Center)
            .wrap(),
    );
}

fn update_action(ui: &mut Ui, updates: &mut Updates, status: &update::Status) {
    match status {
        update::Status::Ready { .. } => {
            if widgets::button(ui, ButtonKind::Primary, None, "Restart to update").clicked()
                && !updates.installing()
            {
                updates.restart_to_update();
            }
        }
        update::Status::Manual { .. } => {
            let total = widgets::button_width(ui, None, "Download")
                + 8.0
                + widgets::button_width(ui, None, "Check for updates");
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add_space((ui.available_width() - total).max(0.0) / 2.0);
                if widgets::button(ui, ButtonKind::Primary, None, "Download").clicked() {
                    ui.ctx()
                        .open_url(egui::OpenUrl::new_tab("https://getmeridian-app.com"));
                }
                if widgets::button(ui, ButtonKind::Secondary, None, "Check for updates").clicked() {
                    updates.check_now();
                }
            });
        }
        update::Status::Failed { .. } => {
            if widgets::button(ui, ButtonKind::Secondary, None, "Try again").clicked() {
                updates.check_now();
            }
        }
        update::Status::Current | update::Status::Unknown => {
            if widgets::button(ui, ButtonKind::Secondary, None, "Check for updates").clicked() {
                updates.check_now();
            }
        }
        update::Status::Downloading { received, total } => {
            update_progress(ui, *received, *total);
        }
        update::Status::Restarting => {
            widgets::spinner(ui, 20.0, theme::accent());
        }
    }
}

fn update_progress(ui: &mut Ui, received: u64, total: u64) {
    let width = ui.available_width().min(220.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let radius = CornerRadius::same(3);
    ui.painter()
        .rect_filled(rect, radius, theme::surface_hover());
    let fraction = if total == 0 {
        0.0
    } else {
        (received as f32 / total as f32).clamp(0.0, 1.0)
    };
    if fraction > 0.0 {
        let filled = Rect::from_min_size(
            rect.min,
            vec2((rect.width() * fraction).max(6.0), rect.height()),
        );
        ui.painter().rect_filled(filled, radius, theme::accent());
    }
}

/// Returns the height of everything in the area, scrolled out of view or not.
fn scrolled(ui: &mut Ui, height: f32, contents: impl FnOnce(&mut Ui)) -> f32 {
    egui::ScrollArea::vertical()
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin::same(RING_ROOM as i8))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    contents(ui);
                });
        })
        .content_size
        .y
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

/// Lays `count` tiles out in rows of three and returns their rects.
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

fn theme_page(ui: &mut Ui, appearance: &mut Appearance, mode: Theme) -> Option<Editor> {
    heading(
        ui,
        "Theme",
        "System follows your computer’s light or dark setting. Each mode can use its own theme.",
    );
    caption(ui, "Mode");
    let light = appearance.theme_for(Theme::Light).palette(Theme::Light);
    let dark = appearance.theme_for(Theme::Dark).palette(Theme::Dark);
    let modes = [
        (Mode::System, Icon::Monitor, "System"),
        (Mode::Light, Icon::Sun, "Light"),
        (Mode::Dark, Icon::Moon, "Dark"),
    ];
    for (rect, (choice, icon, label)) in grid(ui, modes.len(), 0.5).into_iter().zip(modes) {
        let selected = appearance.mode == choice;
        let response = tile(ui, rect, label, selected, |painter, preview| match choice {
            Mode::System => {
                let split = preview.center().x;
                let left = Rect::from_min_max(preview.min, pos2(split, preview.bottom()));
                let right = Rect::from_min_max(pos2(split, preview.top()), preview.max);
                paint_preview(&painter.with_clip_rect(left), preview, &light);
                paint_preview(&painter.with_clip_rect(right), preview, &dark);
            }
            Mode::Light => paint_preview(painter, preview, &light),
            Mode::Dark => paint_preview(painter, preview, &dark),
        });
        let label_row = label_row(rect);
        let glyph = Rect::from_center_size(
            pos2(
                label_row.left() + widgets::ICON_INLINE / 2.0,
                label_row.center().y,
            ),
            Vec2::splat(widgets::ICON_INLINE),
        );
        let color = if selected {
            theme::text_strong()
        } else {
            theme::text_muted()
        };
        widgets::paint_icon(ui, glyph, icon, color);
        ui.painter().text(
            pos2(glyph.right() + 8.0, label_row.center().y),
            Align2::LEFT_CENTER,
            label,
            theme::medium(13.0),
            color,
        );
        if response.clicked() && !selected {
            appearance.mode = choice;
            ui.ctx().request_repaint();
        }
    }

    ui.add_space(28.0);
    caption(ui, "Themes");
    let mut editor = None;
    let built_in = appearance
        .themes()
        .filter(|theme| !theme.custom)
        .map(|theme| theme.id.to_owned())
        .collect::<Vec<_>>();
    theme_grid(ui, appearance, &built_in, mode, false, &mut editor);

    ui.add_space(24.0);
    caption(ui, "Your themes");
    let custom = appearance
        .custom_themes
        .iter()
        .map(|theme| theme.id.clone())
        .collect::<Vec<_>>();
    theme_grid(ui, appearance, &custom, mode, true, &mut editor);
    editor
}

fn theme_grid(
    ui: &mut Ui,
    appearance: &mut Appearance,
    ids: &[String],
    mode: Theme,
    with_new: bool,
    editor: &mut Option<Editor>,
) {
    let rects = grid(ui, ids.len() + usize::from(with_new), 0.56);
    for (rect, id) in rects.iter().zip(ids) {
        let action = ui
            .push_id(id, |ui| theme_card(ui, *rect, appearance, id, mode))
            .inner;
        if let Some(action) = action {
            match action {
                CardAction::Use(mode) => appearance.assign(id, mode),
                CardAction::Edit => {
                    *editor = appearance
                        .custom_themes
                        .iter()
                        .find(|theme| &theme.id == id)
                        .map(|theme| Editor::edit(theme, mode));
                }
            }
            ui.ctx().request_repaint();
        }
    }
    if with_new
        && let Some(rect) = rects.last()
        && new_theme_card(ui, *rect, appearance.theme_for(mode).name).clicked()
    {
        *editor = Some(Editor::new(appearance.theme_for(mode), mode));
    }
}

enum CardAction {
    Use(Option<Theme>),
    Edit,
}

fn theme_card(
    ui: &mut Ui,
    rect: Rect,
    appearance: &Appearance,
    id: &str,
    mode: Theme,
) -> Option<CardAction> {
    let theme = appearance.theme(id);
    let active = appearance.theme_for(mode).id == id;
    let palette = theme.palette(mode);
    let name = format!("{} theme", theme.name);
    let response = tile(ui, rect, &name, active, |painter, preview| {
        paint_preview(painter, preview, &palette);
    });
    let mut action = response.clicked().then_some(CardAction::Use(None));

    let label_row = label_row(rect);
    let mut x = label_row.right() - SWATCH / 2.0;
    for (variant, picked, word) in [
        (Theme::Dark, &appearance.dark_theme, "dark"),
        (Theme::Light, &appearance.light_theme, "light"),
    ] {
        let center = pos2(x, label_row.center().y);
        let label = format!("Use {} in {word} mode", theme.name);
        if swatch(ui, center, &theme.palette(variant), picked == id, &label).clicked() {
            action = Some(CardAction::Use(Some(variant)));
        }
        x -= SWATCH + 8.0;
    }
    let name_width = x + SWATCH / 2.0 - label_row.left() - 4.0;
    let color = if active {
        theme::text_strong()
    } else {
        theme::text()
    };
    let galley = widgets::single_line(ui, theme.name, theme::medium(13.0), color, name_width);
    ui.painter().galley(
        pos2(
            label_row.left(),
            label_row.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );

    if theme.custom {
        let center = preview_rect(rect).right_top() + vec2(-18.0, 18.0);
        ui.painter().rect(
            Rect::from_center_size(center, Vec2::splat(28.0)),
            CornerRadius::same(theme::RADIUS),
            theme::raised(),
            Stroke::new(1.0, theme::border_strong()),
            StrokeKind::Inside,
        );
        let label = format!("Edit {}", theme.name);
        if widgets::icon_button_at(ui, center, Icon::Pencil, 28.0, &label).clicked() {
            action = Some(CardAction::Edit);
        }
    }
    action
}

fn new_theme_card(ui: &mut Ui, rect: Rect, base: &str) -> Response {
    let id = ui.make_persistent_id("new-theme");
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), "New theme"));
    let hover = widgets::ease(ui, id.with("hover"), response.hovered());
    let preview = preview_rect(rect);
    let radius = CornerRadius::same(theme::RADIUS_LG);
    ui.painter().rect(
        preview,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface(), hover),
        Stroke::new(
            1.0,
            theme::border().lerp_to_gamma(theme::border_strong(), hover),
        ),
        StrokeKind::Inside,
    );
    focus_ring(ui, &response, preview);
    let color = theme::text_muted().lerp_to_gamma(theme::text_strong(), hover);
    widgets::paint_icon(
        ui,
        Rect::from_center_size(
            preview.center() - vec2(0.0, 10.0),
            Vec2::splat(widgets::ICON_LABEL),
        ),
        Icon::Plus,
        color,
    );
    let detail = widgets::single_line(
        ui,
        &format!("Starts from {base}"),
        theme::body(12.0),
        theme::text_faint(),
        preview.width() - 24.0,
    );
    ui.painter().galley(
        pos2(
            preview.center().x - detail.size().x / 2.0,
            preview.center().y + 6.0,
        ),
        detail,
        theme::text_faint(),
    );
    let label_row = label_row(rect);
    ui.painter().text(
        pos2(label_row.left(), label_row.center().y),
        Align2::LEFT_CENTER,
        "New theme",
        theme::medium(13.0),
        theme::text(),
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn preview_rect(tile: Rect) -> Rect {
    Rect::from_min_max(tile.min, pos2(tile.right(), tile.bottom() - LABEL_ROW))
}

fn label_row(tile: Rect) -> Rect {
    Rect::from_min_max(pos2(tile.left() + 2.0, tile.bottom() - LABEL_ROW), tile.max)
}

/// A clickable preview with a label row below, ringed in the accent while
/// `selected`.
fn tile(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    selected: bool,
    paint: impl FnOnce(&Painter, Rect),
) -> Response {
    let id = ui.make_persistent_id(("tile", label));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), selected, label));
    let hover = widgets::ease(ui, id.with("hover"), response.hovered());
    let ring = widgets::ease(ui, id.with("selected"), selected);
    let preview = preview_rect(rect);
    let radius = CornerRadius::same(theme::RADIUS_LG);
    let painter = ui
        .painter()
        .with_clip_rect(preview.intersect(ui.clip_rect()));
    paint(&painter, preview);
    ui.painter().rect_stroke(
        preview,
        radius,
        Stroke::new(
            1.0,
            theme::border_strong().lerp_to_gamma(theme::text_faint(), hover),
        ),
        StrokeKind::Inside,
    );
    if ring > 0.0 {
        ui.painter().rect_stroke(
            preview.expand(3.0),
            CornerRadius::same(theme::RADIUS_LG + 3),
            Stroke::new(2.0, theme::accent().gamma_multiply(ring)),
            StrokeKind::Inside,
        );
    }
    focus_ring(ui, &response, preview);
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn focus_ring(ui: &Ui, response: &Response, preview: Rect) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            preview.expand(3.0),
            CornerRadius::same(theme::RADIUS_LG + 3),
            Stroke::new(1.0, theme::accent_strong()),
            StrokeKind::Inside,
        );
    }
}

/// A round chip of one variant: its page with an accent dot.
fn swatch(
    ui: &mut Ui,
    center: egui::Pos2,
    palette: &Palette,
    picked: bool,
    label: &str,
) -> Response {
    let rect = Rect::from_center_size(center, Vec2::splat(SWATCH + 6.0));
    let response = ui.interact(rect, ui.make_persistent_id(label), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), picked, label));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    let painter = ui.painter();
    let radius = SWATCH / 2.0;
    painter.circle(
        center,
        radius,
        palette.bg,
        Stroke::new(
            1.0,
            theme::border_strong().lerp_to_gamma(theme::text_muted(), hover),
        ),
    );
    painter.circle_filled(center, radius * 0.42, palette.accent);
    if picked {
        painter.circle_stroke(center, radius + 2.5, Stroke::new(1.5, theme::accent()));
    }
    if response.has_focus() {
        painter.circle_stroke(
            center,
            radius + 2.5,
            Stroke::new(1.0, theme::accent_strong()),
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.on_hover_text(label)
}

/// A miniature Meridian window in `palette`: sidebar, a short exchange,
/// a code block and the composer.
fn paint_preview(painter: &Painter, rect: Rect, palette: &Palette) {
    let radius = theme::RADIUS_LG;
    let (width, height) = (rect.width(), rect.height());
    let pad = (width * 0.05).clamp(6.0, 12.0);
    let bar = (height * 0.04).clamp(3.0, 5.0);
    let line = |x: f32, y: f32, length: f32, color: Color32| {
        painter.rect_filled(
            Rect::from_min_size(pos2(x, y - bar / 2.0), vec2(length.max(0.0), bar)),
            CornerRadius::same((bar / 2.0) as u8),
            color,
        );
    };
    painter.rect_filled(rect, CornerRadius::same(radius), palette.bg);

    let side = Rect::from_min_max(rect.min, pos2(rect.left() + width * 0.28, rect.bottom()));
    painter.rect_filled(
        side,
        CornerRadius {
            nw: radius,
            sw: radius,
            ne: 0,
            se: 0,
        },
        palette.sidebar,
    );
    let brand_y = side.top() + pad + bar;
    painter.circle_filled(pos2(side.left() + pad + bar, brand_y), bar, palette.accent);
    line(
        side.left() + pad + bar * 3.0,
        brand_y,
        side.width() * 0.4,
        palette.text_strong,
    );
    let row = (height * 0.13).max(8.0);
    for (index, length) in [0.56, 0.66, 0.46, 0.58].into_iter().enumerate() {
        let y = brand_y + row * (index as f32 + 1.4);
        let selected = index == 1;
        if selected {
            painter.rect_filled(
                Rect::from_min_max(
                    pos2(side.left() + pad * 0.5, y - row * 0.4),
                    pos2(side.right() - pad * 0.5, y + row * 0.4),
                ),
                CornerRadius::same(3),
                palette.surface_hover,
            );
        }
        let color = if selected {
            palette.text_strong
        } else {
            palette.text_faint
        };
        line(side.left() + pad, y, side.width() * length - pad, color);
    }

    let content = Rect::from_min_max(pos2(side.right(), rect.top()), rect.max).shrink(pad);
    let bubble = Rect::from_min_size(
        pos2(content.right() - content.width() * 0.44, content.top()),
        vec2(content.width() * 0.44, (height * 0.12).max(bar * 3.0)),
    );
    painter.rect_filled(bubble, CornerRadius::same(4), palette.surface_hover);
    line(
        bubble.left() + pad * 0.7,
        bubble.center().y,
        bubble.width() * 0.6,
        palette.text,
    );
    let mut y = bubble.bottom() + row * 0.6;
    for length in [0.84, 0.62] {
        line(
            content.left(),
            y,
            content.width() * length,
            palette.text_muted,
        );
        y += bar * 2.6;
    }
    let code = Rect::from_min_size(
        pos2(content.left(), y - bar),
        vec2(content.width() * 0.86, (height * 0.2).max(bar * 4.0)),
    );
    painter.rect(
        code,
        CornerRadius::same(4),
        palette.code,
        Stroke::new(1.0, palette.border),
        StrokeKind::Inside,
    );
    let mut x = code.left() + pad * 0.7;
    let code_y = code.top() + code.height() * 0.36;
    for (length, color) in [
        (0.14, palette.syntax_keyword),
        (0.24, palette.syntax_function),
        (0.3, palette.syntax_string),
    ] {
        line(x, code_y, code.width() * length, color);
        x += code.width() * length + bar * 1.4;
    }
    line(
        code.left() + pad * 0.7 + code.width() * 0.08,
        code.top() + code.height() * 0.68,
        code.width() * 0.4,
        palette.text_faint,
    );

    let composer = Rect::from_min_max(
        pos2(
            content.left(),
            content.bottom() - (height * 0.17).max(bar * 4.0),
        ),
        content.max,
    );
    painter.rect(
        composer,
        CornerRadius::same(5),
        palette.surface,
        Stroke::new(1.0, palette.border_strong),
        StrokeKind::Inside,
    );
    line(
        composer.left() + pad * 0.8,
        composer.center().y,
        composer.width() * 0.32,
        palette.text_faint,
    );
    painter.circle_filled(
        pos2(
            composer.right() - composer.height() * 0.5,
            composer.center().y,
        ),
        composer.height() * 0.28,
        palette.primary,
    );
}

enum EditorAction {
    Close,
    Back,
    Save,
    Delete,
}

fn editor_page(ui: &mut Ui, editor: &mut Editor, title: &str, height: f32) -> Option<EditorAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if widgets::icon_button(ui, Icon::ChevronLeft, 28.0, "Back to theme").clicked() {
            action = Some(EditorAction::Back);
        }
        ui.label(
            RichText::new(title)
                .font(theme::medium(17.0))
                .color(theme::text_strong()),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Cross, 28.0, "Close settings").clicked() {
                action = Some(EditorAction::Close);
            }
        });
    });
    ui.add_space(16.0);

    let width = ui.available_width();
    let fields = ((width - 24.0) * 0.5).floor();
    egui::ScrollArea::vertical()
        .max_height(height - BUTTON_ROW)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(24.0, 0.0);
                ui.allocate_ui_with_layout(vec2(fields, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(fields);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    editor_fields(ui, editor);
                });
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        editor_preview(ui, editor);
                    },
                );
            });
        });

    ui.add_space(20.0);
    editor_buttons(ui, editor).or(action)
}

const BUTTON_ROW: f32 = widgets::BUTTON_HEIGHT + 20.0 + 44.0;

fn editor_fields(ui: &mut Ui, editor: &mut Editor) {
    caption(ui, "Name");
    let name = widgets::input_bar()
        .show(ui, |ui| {
            ui.add(
                widgets::bar_text(&mut editor.name, "Theme name")
                    .char_limit(NAME_LIMIT)
                    .desired_width(f32::INFINITY),
            )
        })
        .inner;
    if std::mem::take(&mut editor.focus_name) {
        name.request_focus();
    }
    ui.add_space(20.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.label(
            RichText::new("Colors")
                .font(theme::medium(12.0))
                .color(theme::text_faint()),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let selected = usize::from(editor.variant == Theme::Dark);
            let id = ui.make_persistent_id("theme-variant");
            if let Some(index) =
                widgets::segmented_sized(ui, id, &["Light", "Dark"], selected, 28.0)
            {
                editor.variant = if index == 0 {
                    Theme::Light
                } else {
                    Theme::Dark
                };
            }
        });
    });
    ui.add_space(8.0);
    let variant = editor.variant;
    let seed = editor.seed_mut();
    let groups: [(&str, [(&str, &mut Color32); 3]); 3] = [
        (
            "",
            [
                ("Background", &mut seed.background),
                ("Text", &mut seed.foreground),
                ("Accent", &mut seed.accent),
            ],
        ),
        (
            "Status",
            [
                ("Success", &mut seed.success),
                ("Warning", &mut seed.warning),
                ("Danger", &mut seed.danger),
            ],
        ),
        (
            "Syntax",
            [
                ("Keyword", &mut seed.keyword),
                ("Function", &mut seed.function),
                ("String", &mut seed.string),
            ],
        ),
    ];
    for (title, rows) in groups {
        if !title.is_empty() {
            ui.add_space(12.0);
            caption(ui, title);
        }
        for (label, color) in rows {
            ui.push_id((label, variant), |ui| color_row(ui, label, color));
        }
    }
}

/// A labelled color with its hex code and a swatch that opens the picker.
fn color_row(ui: &mut Ui, label: &str, color: &mut Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), COLOR_ROW), Sense::hover());
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let name = row.label(
        RichText::new(label)
            .font(theme::body(13.0))
            .color(theme::text()),
    );
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.spacing_mut().interact_size = Vec2::splat(28.0);
        egui::color_picker::color_edit_button_srgba(ui, color, egui::color_picker::Alpha::Opaque)
            .on_hover_text(format!("Pick the {} color", label.to_lowercase()));
        hex_field(ui, color).labelled_by(name.id);
    });
}

fn hex_field(ui: &mut Ui, color: &mut Color32) -> Response {
    let id = ui.scope_id().with("hex");
    let mut text = ui
        .data(|data| data.get_temp::<String>(id))
        .unwrap_or_else(|| theme::to_hex(*color));
    let valid = theme::parse_hex(&text).is_some();
    let stroke = if valid {
        theme::border()
    } else {
        theme::danger()
    };
    let response = Frame::new()
        .fill(theme::code())
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(8, 0))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut text)
                    .id(id.with("edit"))
                    .frame(Frame::NONE)
                    .margin(Margin::ZERO)
                    .font(theme::mono(12.5))
                    .char_limit(7)
                    .desired_width(64.0)
                    .min_size(vec2(64.0, 28.0))
                    .align(Align2::LEFT_CENTER),
            )
        })
        .inner;
    if response.changed()
        && let Some(parsed) = theme::parse_hex(&text)
    {
        *color = parsed;
    }
    if !response.has_focus() {
        text = theme::to_hex(*color);
    }
    ui.data_mut(|data| data.insert_temp(id, text));
    response
}

fn editor_preview(ui: &mut Ui, editor: &Editor) {
    caption(ui, "Preview");
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, (width * 0.66).round()), Sense::hover());
    let palette = theme::derive(editor.seed());
    paint_preview(ui.painter(), rect, &palette);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_LG),
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
    ui.add_space(12.0);
    ui.label(
        RichText::new("The whole app shows your draft until you save or go back.")
            .font(theme::body(12.5))
            .color(theme::text_muted()),
    );
    let seed = editor.seed();
    let adjusted = [
        ("text", seed.foreground, palette.text_strong),
        ("accent", seed.accent, palette.accent),
        ("success", seed.success, palette.success),
        ("warning", seed.warning, palette.warning),
        ("danger", seed.danger, palette.danger),
        ("keyword", seed.keyword, palette.syntax_keyword),
        ("function", seed.function, palette.syntax_function),
        ("string", seed.string, palette.syntax_string),
    ]
    .into_iter()
    .filter(|(_, picked, shown)| picked != shown)
    .map(|(name, ..)| name)
    .collect::<Vec<_>>();
    if !adjusted.is_empty() {
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::warning());
            ui.label(
                RichText::new(format!(
                    "Adjusted to stay readable on this background: {}.",
                    adjusted.join(", ")
                ))
                .font(theme::body(12.5))
                .color(theme::text_muted()),
            );
        });
    }
}

fn editor_buttons(ui: &mut Ui, editor: &mut Editor) -> Option<EditorAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if editor.confirm_delete {
            ui.label(
                RichText::new(format!("Delete “{}”?", editor.saved.0))
                    .font(theme::body(13.0))
                    .color(theme::text()),
            );
            if widgets::button(ui, ButtonKind::Danger, Some(Icon::Trash), "Delete").clicked() {
                action = Some(EditorAction::Delete);
            }
            if widgets::button(ui, ButtonKind::Ghost, None, "Keep").clicked() {
                editor.confirm_delete = false;
            }
        } else if editor.id.is_some()
            && widgets::button(ui, ButtonKind::Ghost, Some(Icon::Trash), "Delete theme").clicked()
        {
            editor.confirm_delete = true;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let can_save =
                !editor.trimmed_name().is_empty() && (editor.dirty() || editor.id.is_none());
            let label = if editor.id.is_some() {
                "Save changes"
            } else {
                "Create theme"
            };
            if ui
                .add_enabled_ui(can_save, |ui| {
                    widgets::button(ui, ButtonKind::Primary, None, label)
                })
                .inner
                .clicked()
            {
                action = Some(EditorAction::Save);
            }
            if widgets::button(ui, ButtonKind::Secondary, None, "Cancel").clicked() {
                action = Some(EditorAction::Back);
            }
        });
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Shape;
    use egui_kittest::kittest::Queryable;
    use meridian_update::identity::Identity;
    use meridian_update::manifest::Release;
    use meridian_update::state::UpdateState;

    fn release() -> Release {
        Release {
            tag: "v0.1.0-preview.181".into(),
            version: "0.1.0-preview.181".into(),
            build: 181,
            sha256: [0; 32],
            bytes: 52_000_000,
            signature: [0; 64],
        }
    }

    fn updates(state: UpdateState) -> Updates {
        let mut updates = Updates::new(Some(Identity {
            bundle: "/Applications/Meridian.app".into(),
            bundle_id: "io.github.shubho0908.meridian".into(),
            build: 180,
            version: "0.1.0".into(),
        }));
        updates.apply(state);
        updates
    }

    fn page_harness(updates: Updates) -> egui_kittest::Harness<'static, Updates> {
        let mut styled = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(520.0, 420.0))
            .build_ui_state(
                move |ui, updates: &mut Updates| {
                    if !styled {
                        theme::install(ui.ctx());
                        styled = true;
                        ui.ctx().request_discard("installing fonts");
                        return;
                    }
                    updates_page(ui, updates);
                },
                updates,
            );
        harness.run();
        harness
    }

    fn card_rect(harness: &egui_kittest::Harness<'_, Updates>) -> Rect {
        harness
            .output()
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Rect(rect)
                    if rect.fill == theme::surface() && rect.rect.width() >= 300.0 =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("the updates card")
    }

    struct Dialog {
        settings: Settings,
        appearance: Appearance,
        updates: Updates,
        styled: bool,
    }

    /// The real dialog, stepped one display frame at a time.
    fn dialog(updates: Updates) -> egui_kittest::Harness<'static, Dialog> {
        let dialog = Dialog {
            settings: Settings::default(),
            appearance: Appearance::default(),
            updates,
            styled: false,
        };
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(1280.0, 820.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                |ui, dialog: &mut Dialog| {
                    let context = &ui.ctx().clone();
                    if !dialog.styled {
                        theme::install(context);
                        dialog.styled = true;
                        context.request_discard("installing fonts");
                        return;
                    }
                    let areas = widgets::AreaSizes::capture(context);
                    dialog.settings.show(
                        context,
                        &mut dialog.appearance,
                        Theme::Dark,
                        true,
                        &mut dialog.updates,
                        &[],
                    );
                    areas.settle(context);
                },
                dialog,
            );
        settle(&mut harness);
        harness
    }

    fn settle(harness: &mut egui_kittest::Harness<'_, Dialog>) {
        for _ in 0..90 {
            harness.step();
        }
    }

    fn dialog_rect(harness: &egui_kittest::Harness<'_, Dialog>) -> Rect {
        let layer = harness.state().settings.layer.expect("the dialog is open");
        harness
            .ctx
            .memory(|memory| memory.area_rect(layer.id))
            .expect("the dialog has a rect")
    }

    /// Steps through a section switch, checking every frame on the way.
    fn switch(harness: &mut egui_kittest::Harness<'_, Dialog>, section: &str) -> Vec<Rect> {
        harness.get_by_role_and_label(Role::Button, section).click();
        let screen = harness.ctx.content_rect().center();
        (0..60)
            .map(|frame| {
                harness.step();
                let rect = dialog_rect(harness);
                assert_eq!(
                    harness.output().platform_output.num_completed_passes,
                    1,
                    "{section} frame {frame} redid its layout"
                );
                // Whole pixels leave an odd size half a pixel off center.
                let drift = (rect.center() - screen).abs().max_elem();
                assert!(
                    drift <= 0.5,
                    "{section} frame {frame} drifted off center: {rect:?}"
                );
                rect
            })
            .collect()
    }

    /// Each step of `values` moves toward the last one and none passes it.
    fn glides(values: &[f32]) -> bool {
        let end = *values.last().unwrap();
        let start = values[0];
        let between = values
            .iter()
            .filter(|value| (**value - start).abs() > 1.0 && (**value - end).abs() > 1.0)
            .count();
        between >= 3
            && values
                .windows(2)
                .all(|pair| (pair[1] - end).abs() <= (pair[0] - end).abs() + 0.01)
    }

    fn inventory(names: &[&str]) -> meridian_provider::agents::AgentInventory {
        use meridian_provider::agents::{AgentInventory, AgentOrigin, AgentRecord};
        AgentInventory {
            warning: None,
            agents: names
                .iter()
                .map(|name| AgentRecord {
                    id: name.to_lowercase(),
                    name: (*name).into(),
                    origin: AgentOrigin::Preset,
                    protocol: meridian_provider::catalog::Protocol::Acp,
                    enabled: true,
                    ready: true,
                    status: "Ready".into(),
                    command: name.to_lowercase(),
                    args: vec![],
                    install_hint: String::new(),
                    resolved_path: Some(format!("/usr/local/bin/{}", name.to_lowercase())),
                    editable: false,
                    removable: false,
                })
                .collect(),
        }
    }

    #[test]
    fn the_dialog_glides_to_fit_each_section_and_back() {
        let mut harness = dialog(updates(UpdateState::Current { build: 180 }));
        let theme = dialog_rect(&harness);
        let chrome = theme.width() - (MAX_WIDTH);

        let frames = switch(&mut harness, "Updates");
        let widths: Vec<f32> = frames.iter().map(Rect::width).collect();
        let heights: Vec<f32> = frames.iter().map(Rect::height).collect();
        assert!(glides(&widths), "{widths:?}");
        assert!(glides(&heights), "{heights:?}");
        let compact = *frames.last().unwrap();
        assert_eq!(compact.width(), NAV_WIDTH + NAV_GAP + UPDATE_WIDTH + chrome);
        // The card fills the page, and the dialog ends where the card does.
        let card = harness
            .output()
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Rect(rect) if rect.fill == theme::surface() => Some(rect.rect),
                _ => None,
            })
            .expect("the updates card");
        assert_eq!(card.width(), UPDATE_WIDTH);
        assert!((compact.right() - card.right() - chrome / 2.0).abs() < 0.5);
        assert!((compact.bottom() - card.bottom() - chrome / 2.0).abs() < 0.5);
        let check = harness
            .get_by_role_and_label(Role::Button, "Check for updates")
            .rect();
        assert!((check.center().x - card.center().x).abs() < 1.0);

        // Agents takes the full width at once but keeps the height until its
        // list arrives, then closes in around it.
        let waiting = *switch(&mut harness, "Agents").last().unwrap();
        assert_eq!(waiting.width(), theme.width());
        assert_eq!(waiting.height(), compact.height());
        harness
            .state_mut()
            .settings
            .apply(&ClientUpdate::AgentsChanged {
                kind: crate::client::AgentChange::Reload,
                result: Ok(inventory(&["Codex", "Kiro", "Goose", "Devin", "Amp"])),
            });
        let frames: Vec<Rect> = (0..60)
            .map(|_| {
                harness.step();
                dialog_rect(&harness)
            })
            .collect();
        let heights: Vec<f32> = frames.iter().map(Rect::height).collect();
        assert!(glides(&heights), "{heights:?}");
        let agents = *frames.last().unwrap();
        assert!(agents.height() > compact.height() && agents.height() < theme.height());
        let last_row = harness.get_by_label("Amp").rect();
        assert!(
            last_row.bottom() < agents.bottom() - chrome / 2.0,
            "the whole list shows without scrolling"
        );

        let frames = switch(&mut harness, "Theme");
        assert_eq!(*frames.last().unwrap(), theme);
    }

    #[test]
    fn a_manual_update_centers_both_actions_and_a_download_shows_progress() {
        let manual = page_harness(updates(UpdateState::Manual { release: release() }));
        let card = card_rect(&manual);
        let download = manual
            .get_by_role_and_label(Role::Button, "Download")
            .rect();
        let check = manual
            .get_by_role_and_label(Role::Button, "Check for updates")
            .rect();
        assert!(
            ((download.left() + check.right()) / 2.0 - card.center().x).abs() < 1.0,
            "download {download:?} check {check:?} card {card:?}"
        );
        assert!(card.contains_rect(download) && card.contains_rect(check));

        let downloading = page_harness(updates(UpdateState::Downloading {
            release: release(),
            received: 26_000_000,
        }));
        let card = card_rect(&downloading);
        let progress = downloading
            .output()
            .shapes
            .iter()
            .any(|entry| matches!(&entry.shape, Shape::Rect(rect) if rect.fill == theme::accent() && card.contains_rect(rect.rect)));
        assert!(
            progress,
            "download progress was not painted inside the card"
        );
    }
}
