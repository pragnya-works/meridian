use super::theme_card::paint_preview;
use super::{COLOR_ROW, NAME_LIMIT, caption};
use crate::appearance::{CustomTheme, ThemeChoice};
use crate::emoji::cluster::{Editable, Field};
use crate::theme::{self, Seed};
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, Response, RichText, Sense, Stroke,
    StrokeKind, Theme, Ui, UiBuilder, Vec2, vec2,
};

pub(super) struct Editor {
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) light: Seed,
    pub(super) dark: Seed,
    pub(super) variant: Theme,
    saved: (String, Seed, Seed),
    confirm_delete: bool,
    focus_name: bool,
}

impl Editor {
    pub(super) fn new(base: ThemeChoice<'_>, variant: Theme) -> Self {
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

    pub(super) fn edit(theme: &CustomTheme, variant: Theme) -> Self {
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

    pub(super) fn seed(&self) -> &Seed {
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

    pub(super) fn dirty(&self) -> bool {
        (&self.name, self.light, self.dark) != (&self.saved.0, self.saved.1, self.saved.2)
    }

    fn trimmed_name(&self) -> &str {
        self.name.trim()
    }
}

pub(super) enum EditorAction {
    Close,
    Back,
    Save,
    Delete,
}

pub(super) fn editor_page(
    ui: &mut Ui,
    editor: &mut Editor,
    title: &str,
    height: f32,
) -> Option<EditorAction> {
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
            ui.add(Field(
                widgets::bar_text(&mut Editable(&mut editor.name), "Theme name")
                    .char_limit(NAME_LIMIT)
                    .desired_width(f32::INFINITY),
            ))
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
            ui.add(Field(
                egui::TextEdit::singleline(&mut Editable(&mut text))
                    .id(id.with("edit"))
                    .frame(Frame::NONE)
                    .margin(Margin::ZERO)
                    .font(theme::mono(12.5))
                    .char_limit(7)
                    .desired_width(64.0)
                    .min_size(vec2(64.0, 28.0))
                    .align(Align2::LEFT_CENTER),
            ))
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
