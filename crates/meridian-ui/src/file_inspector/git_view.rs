mod actions;
mod composer;
mod dialogs;
mod file_list;
mod notices;
#[cfg(test)]
mod tests;

use super::git::{Git, Source};
use super::view::{INSET, TABS, TEXT_COLUMN, band};
use crate::{theme, widgets};
pub(super) use composer::{Dock, dock};
pub(super) use dialogs::{confirm_dialog, pull_request_dialog};
use egui::{
    Align, Color32, CornerRadius, Layout, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, WidgetInfo, pos2, vec2,
};
pub(super) use file_list::{ListAction, file_list};

const CHECKBOX: f32 = 14.0;

pub(super) fn tabs(ui: &mut Ui, git: &mut Git, turns: usize) {
    let repository = git.status.value.is_some();
    let uncommitted = git.uncommitted.value.as_ref().map(|diff| diff.files.len());
    let branch = git.branch.value.as_ref().map(|diff| diff.files.len());
    band(ui, TABS, theme::bg(), true, |ui| {
        let rect = ui.max_rect();
        let mut rest = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    pos2(rect.left() + TEXT_COLUMN - 12.0 - INSET, rect.top()),
                    rect.max,
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        rest.spacing_mut().item_spacing.x = 2.0;
        let mut pick = |ui: &mut Ui, source, label, count| {
            if source_tab(ui, git.source == source, label, count).clicked() {
                git.source = source;
            }
        };
        pick(&mut rest, Source::Turns, "Turns", Some(turns));
        if repository || git.status.loading() {
            pick(&mut rest, Source::Uncommitted, "Uncommitted", uncommitted);
            pick(&mut rest, Source::Branch, "Branch", branch);
        }
    });
    if !repository && !git.status.loading() {
        git.source = Source::Turns;
    }
}

fn source_tab(ui: &mut Ui, selected: bool, label: &str, count: Option<usize>) -> Response {
    let font = theme::medium(13.0);
    let label_galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), theme::text());
    let count_text = count
        .filter(|count| *count > 0)
        .map(|count| count.to_string());
    let count_galley = count_text.as_ref().map(|text| {
        ui.painter()
            .layout_no_wrap(text.clone(), theme::mono(11.0), theme::text_muted())
    });
    let chip_width = count_galley
        .as_ref()
        .map_or(0.0, |galley| (galley.size().x + 10.0).max(18.0) + 6.0);
    let width = (label_galley.size().x + chip_width + 20.0).ceil();
    let (rect, response) = ui.allocate_exact_size(vec2(width, TABS), Sense::click());
    let accessible = match &count_text {
        Some(count) if count == "1" => format!("{label}, 1 file"),
        Some(count) => format!("{label}, {count} files"),
        None => label.to_owned(),
    };
    response
        .widget_info(|| WidgetInfo::selected(Role::Tab, ui.is_enabled(), selected, &accessible));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    let pill = rect.shrink2(vec2(0.0, 5.0));
    ui.painter().rect_filled(
        pill,
        theme::RADIUS_SM,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    if selected {
        ui.painter().rect_filled(
            Rect::from_min_max(
                pos2(rect.left() + 8.0, rect.bottom() - 2.0),
                pos2(rect.right() - 8.0, rect.bottom()),
            ),
            0,
            theme::accent(),
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            pill,
            theme::RADIUS_SM,
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let color = if selected {
        theme::text_strong()
    } else {
        theme::text_muted().lerp_to_gamma(theme::text_strong(), hover)
    };
    let x = rect.left() + 10.0;
    ui.painter().galley(
        pos2(x, rect.center().y - label_galley.size().y / 2.0),
        label_galley.clone(),
        color,
    );
    if let Some(galley) = count_galley {
        let chip = Rect::from_min_size(
            pos2(x + label_galley.size().x + 6.0, rect.center().y - 9.0),
            vec2((galley.size().x + 10.0).max(18.0), 18.0),
        );
        ui.painter().rect_filled(
            chip,
            CornerRadius::same(9),
            if selected {
                theme::surface_hover()
            } else {
                theme::surface()
            },
        );
        ui.painter().galley(
            chip.center() - galley.size() / 2.0,
            galley,
            if selected {
                theme::text()
            } else {
                theme::text_muted()
            },
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn header_subtitle(git: &Git) -> String {
    let Some(status) = &git.status.value else {
        return if git.status.error.is_some() {
            "Read-only".to_owned()
        } else {
            String::new()
        };
    };
    let branch = status.branch.as_deref().unwrap_or("detached HEAD");
    match (status.ahead, status.behind) {
        (0, 0) => branch.to_owned(),
        (ahead, 0) => format!("{branch} · ↑{ahead}"),
        (0, behind) => format!("{branch} · ↓{behind}"),
        (ahead, behind) => format!("{branch} · ↑{ahead} ↓{behind}"),
    }
}
