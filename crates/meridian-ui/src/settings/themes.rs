use super::editor::Editor;
use super::theme_card::{focus_ring, paint_preview, swatch, tile};
use super::{LABEL_ROW, SWATCH, caption, grid, heading};
use crate::appearance::{Appearance, Mode};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align2, Color32, CornerRadius, Rect, Response, Role, Sense, Stroke, StrokeKind, Theme, Ui,
    Vec2, WidgetInfo, pos2, vec2,
};

pub(super) fn theme_page(ui: &mut Ui, appearance: &mut Appearance, mode: Theme) -> Option<Editor> {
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

pub(super) fn preview_rect(tile: Rect) -> Rect {
    Rect::from_min_max(tile.min, pos2(tile.right(), tile.bottom() - LABEL_ROW))
}

fn label_row(tile: Rect) -> Rect {
    Rect::from_min_max(pos2(tile.left() + 2.0, tile.bottom() - LABEL_ROW), tile.max)
}
