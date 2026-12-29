use super::{
    INSET, META, ROW, TEXT_COLUMN, band, changes_label, path_parts, quiet, revision_label, status,
};
use crate::file_inspector::changes::{Revision, Tally, TurnChanges};
use crate::file_inspector::{Selected, code};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, Color32, Frame, Label, Layout, Margin, Rect, Response, RichText, Role, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2,
};

pub(crate) fn diff(
    ui: &mut Ui,
    file: &mut Selected,
    revisions: &[&Revision],
    taken_back: Option<&str>,
) {
    let Some(mut index) = revisions.len().checked_sub(1) else {
        if let Some(hint) = taken_back {
            reverted(
                ui,
                "This thread’s changes to this file were taken back.",
                hint,
            );
            return;
        }
        status(
            ui,
            Some(Icon::Branch),
            "No captured changes",
            "Meridian hasn’t recorded a change to this file in this thread.",
        );
        return;
    };
    if let Some(source) = &file.source
        && let Some(selected) = revisions
            .iter()
            .position(|revision| &revision.source == source)
    {
        index = selected;
    }
    let initial = index;
    band(ui, META, theme::surface(), true, |ui| {
        let revision = &revisions[index];
        if revisions.len() == 1 {
            ui.add(Label::new(quiet(revision_label(revision, index))).truncate());
        } else {
            revision_picker(ui, revisions, &mut index);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let stats = changes_label(revisions[index].tally);
            ui.add(Label::new(stats).truncate());
        });
    });
    let revision = &revisions[index];
    if index != initial {
        file.source = Some(revision.source.clone());
    }
    if revision.rows.is_empty() {
        status(
            ui,
            Some(Icon::Branch),
            "No text diff",
            "Meridian recorded this change without a text patch.",
        );
    } else {
        code::patch(ui, &file.path, revision);
    }
}

fn reverted(ui: &mut Ui, what: &str, hint: &str) {
    let undo = format!("{what} {hint}");
    status(ui, Some(Icon::Undo), "Changes reverted", &undo);
}

fn revision_picker(ui: &mut Ui, revisions: &[&Revision], index: &mut usize) {
    let label = format!(
        "{} · {}/{}",
        revisions[*index].label,
        *index + 1,
        revisions.len()
    );
    let galley = widgets::single_line(ui, &label, theme::medium(12.0), theme::text_muted(), 190.0);
    let width = galley.size().x + 12.0 + widgets::ICON_INDICATOR + 16.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click());
    response
        .widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), "Captured revisions"));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    ui.painter().rect_filled(
        rect,
        theme::RADIUS_SM,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    ui.painter().galley(
        pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::text_muted(),
    );
    widgets::paint_icon(
        ui,
        Rect::from_center_size(
            pos2(
                rect.right() - 8.0 - widgets::ICON_INDICATOR / 2.0,
                rect.center().y,
            ),
            vec2(widgets::ICON_INDICATOR, widgets::ICON_INDICATOR),
        ),
        Icon::ChevronDown,
        theme::text_faint(),
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    egui::Popup::menu(&response)
        .frame(widgets::menu_frame())
        .show(|ui| {
            ui.set_min_width(190.0);
            for (i, revision) in revisions.iter().enumerate().rev() {
                let label = revision_label(revision, i);
                if widgets::menu_item(ui, None, &label, theme::text()).clicked() {
                    *index = i;
                    ui.close();
                }
            }
        });
}

pub(crate) fn changed_files(ui: &mut Ui, changes: &TurnChanges, titled: bool) -> Option<String> {
    if changes.files.is_empty() {
        gaps(ui, changes);
        if !changes.taken_back.is_empty() {
            reverted(
                ui,
                "This thread’s file changes were taken back.",
                changes.all_taken_back().undo_hint(),
            );
            return None;
        }
        status(
            ui,
            Some(Icon::Branch),
            "No captured changes",
            "Files will appear here when Meridian records changes in this thread.",
        );
        return None;
    }
    if titled {
        band(ui, META, theme::surface(), true, |ui| {
            let files = match changes.files.len() {
                1 => "1 file changed while the agent was working".into(),
                count => format!("{count} files changed while the agent was working"),
            };
            ui.add(Label::new(quiet(files)).truncate());
        });
    }
    gaps(ui, changes);
    let mut selection = None;
    ScrollArea::vertical()
        .id_salt("changed-files")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (path, total) in &changes.totals {
                if changed_file(ui, path, *total).clicked() {
                    selection = Some(path.clone());
                }
            }
        });
    selection
}

fn gaps(ui: &mut Ui, changes: &TurnChanges) {
    let failed = (changes.failed > 0).then(|| {
        format!(
            "Meridian couldn’t record every file changed by {} of this thread’s turns.",
            changes.failed
        )
    });
    let outside = (!changes.outside.is_empty()).then(|| {
        format!(
            "The agent also worked in {}. Files changed there show only when the agent reports them.",
            folder_names(&changes.outside)
        )
    });
    for text in [failed, outside].into_iter().flatten() {
        Frame::new()
            .fill(theme::surface())
            .inner_margin(Margin::symmetric(INSET as i8, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::warning());
                    ui.add(
                        Label::new(
                            RichText::new(text)
                                .font(theme::body(12.0))
                                .color(theme::text_muted()),
                        )
                        .wrap(),
                    );
                });
            });
        let rule = ui.available_rect_before_wrap();
        ui.painter().hline(
            rule.x_range(),
            rule.top() - 0.5,
            Stroke::new(1.0, theme::border()),
        );
    }
}

fn folder_names(folders: &[String]) -> String {
    const SHOWN: usize = 3;
    let names = folders[..folders.len().min(SHOWN)].join(", ");
    match folders.len().saturating_sub(SHOWN) {
        0 => names,
        more => format!("{names} and {more} more"),
    }
}

fn changed_file(ui: &mut Ui, path: &str, tally: Tally) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), path));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    if hover > 0.0 {
        ui.painter().rect_filled(
            rect,
            0,
            Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover * 0.6),
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            theme::RADIUS_SM,
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let painter = ui.painter().with_clip_rect(rect);
    widgets::paint_icon(
        ui,
        Rect::from_center_size(
            pos2(rect.left() + INSET + 8.0, rect.center().y),
            vec2(15.0, 15.0),
        ),
        Icon::File,
        theme::text_faint(),
    );
    let right = rect.right() - INSET;
    let stats = changes_label(tally);
    let stats_galley = ui.fonts_mut(|fonts| fonts.layout_job(stats.clone()));
    let stats_width = stats_galley.size().x;
    if stats_width > 0.0 {
        painter.galley(
            pos2(
                right - stats_width,
                rect.center().y - stats_galley.size().y / 2.0,
            ),
            stats_galley,
            theme::text_muted(),
        );
    }
    let (name, parent) = path_parts(path);
    let x = rect.left() + TEXT_COLUMN;
    let name_galley = widgets::single_line(
        ui,
        name,
        theme::medium(13.0),
        theme::text(),
        (right - stats_width - 12.0 - x).max(0.0),
    );
    let name_width = name_galley.size().x;
    painter.galley(
        pos2(x, rect.center().y - name_galley.size().y / 2.0),
        name_galley,
        theme::text(),
    );
    if parent != "Workspace root" && !parent.is_empty() {
        let folder_x = x + name_width + 6.0;
        let folder_galley = widgets::single_line(
            ui,
            parent,
            theme::body(12.0),
            theme::text_faint(),
            (right - stats_width - 12.0 - folder_x).max(0.0),
        );
        painter.galley(
            pos2(folder_x, rect.center().y - folder_galley.size().y / 2.0),
            folder_galley,
            theme::text_faint(),
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(path)
}
