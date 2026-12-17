//! How the add-project surfaces are drawn: the popover's rows and footer,
//! the problem bar, the welcome page's shortcut button.

use super::popover::Problem;
use super::{abbreviate, open_shortcut};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::text::{CCursor, LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, Id, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use meridian_server::workspace_files::folders::Folder;
use std::path::Path;

pub(super) const FIELD: f32 = 42.0;
pub(super) const ROW: f32 = 32.0;
/// Rows inset from the popover's edges, and their content from the row's.
const ROW_MARGIN: f32 = 6.0;
const ROW_PAD: f32 = 8.0;
pub(super) const LIST_PAD: f32 = 6.0;
pub(super) const GLYPH: f32 = widgets::ICON_INLINE;
pub(super) const GLYPH_GAP: f32 = 10.0;
const SECTION: f32 = 26.0;
pub(super) const FOOTER: f32 = 34.0;

/// A project sent to the server and not yet in its list: the accent row
/// with a spinner where its thread count goes.
pub(super) fn pending_row(ui: &mut Ui, title: &str) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, true, format!("Adding {title}"))
    });
    let plate = rect.shrink2(vec2(0.0, 1.0));
    ui.painter().rect(
        plate,
        CornerRadius::same(theme::RADIUS),
        theme::accent_wash(),
        Stroke::new(1.0, wash_ring()),
        StrokeKind::Inside,
    );
    let glyph = Rect::from_min_size(
        pos2(
            rect.left() + widgets::ROW_INSET,
            rect.center().y - GLYPH / 2.0,
        ),
        Vec2::splat(GLYPH),
    );
    widgets::paint_icon(ui, glyph, Icon::Folder, theme::accent_strong());
    let spinner = Rect::from_center_size(
        pos2(
            rect.right() - widgets::ROW_INSET - GLYPH / 2.0,
            rect.center().y,
        ),
        Vec2::splat(12.0),
    );
    widgets::paint_spinner(ui, spinner, theme::accent());
    let left = glyph.right() + 8.0;
    let galley = widgets::single_line(
        ui,
        title,
        theme::medium(13.0),
        theme::text_strong(),
        spinner.left() - 8.0 - left,
    );
    ui.painter().galley(
        pos2(left, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::text_strong(),
    );
}

pub(super) fn wash_ring() -> Color32 {
    theme::accent_wash().lerp_to_gamma(theme::accent(), 0.12)
}

/// The highlighted row's plate, or the faint hover plate.
pub(super) fn row_plate(ui: &Ui, rect: Rect, on: bool) -> Rect {
    let plate = Rect::from_min_max(
        pos2(rect.left() + ROW_MARGIN, rect.top()),
        pos2(rect.right() - ROW_MARGIN, rect.bottom()),
    );
    if on {
        ui.painter().rect(
            plate,
            CornerRadius::same(theme::RADIUS_SM + 1),
            theme::accent_wash(),
            Stroke::new(1.0, wash_ring()),
            StrokeKind::Inside,
        );
    }
    plate
}

pub(super) fn browse_row(ui: &mut Ui, on: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Open folder…"));
    let plate = row_plate(ui, rect, on);
    let color = if on {
        theme::text_strong()
    } else {
        theme::text()
    };
    let glyph = Rect::from_min_size(
        pos2(plate.left() + ROW_PAD, rect.center().y - GLYPH / 2.0),
        Vec2::splat(GLYPH),
    );
    widgets::paint_icon(
        ui,
        glyph,
        Icon::Folder,
        if on { color } else { theme::text_muted() },
    );
    ui.painter().text(
        pos2(glyph.right() + GLYPH_GAP, rect.center().y),
        Align2::LEFT_CENTER,
        "Open folder…",
        theme::body(13.0),
        color,
    );
    let keys = open_shortcut();
    let size = widgets::keycap_size(ui, keys);
    let cap = Rect::from_min_size(
        pos2(
            plate.right() - ROW_PAD - size.x,
            rect.center().y - size.y / 2.0,
        ),
        size,
    );
    widgets::paint_keycap(ui, cap, keys);
    pointer_on_hover(ui, &response);
    response
}

pub(super) fn folder_row(
    ui: &mut Ui,
    folder: &Folder,
    on: bool,
    typed: Option<&str>,
    home: Option<&Path>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, folder.name.as_str()));
    let plate = row_plate(ui, rect, on);
    let glyph = Rect::from_min_size(
        pos2(plate.left() + ROW_PAD, rect.center().y - GLYPH / 2.0),
        Vec2::splat(GLYPH),
    );
    let strong = if on {
        theme::text_strong()
    } else {
        theme::text()
    };
    widgets::paint_icon(
        ui,
        glyph,
        Icon::Folder,
        if on { strong } else { theme::text_muted() },
    );

    // Trailing details first, so the name gets whatever room is left.
    let mut right = plate.right() - ROW_PAD;
    if on && typed.is_some() {
        let galley =
            ui.painter()
                .layout_no_wrap("↵".to_owned(), theme::body(12.0), theme::text_muted());
        right -= galley.size().x;
        ui.painter().galley(
            pos2(right, rect.center().y - galley.size().y / 2.0),
            galley,
            theme::text_muted(),
        );
        right -= 6.0;
    }
    if folder.project {
        right = trailing_text(ui, right, rect.center().y, "Already added");
    } else if let Some(branch) = &folder.branch {
        right = branch_badge(ui, right, rect.center().y, branch);
    } else if folder.repository {
        right = trailing_text(ui, right, rect.center().y, "detached");
    } else if typed.is_some() {
        right = trailing_text(ui, right, rect.center().y, "not a git repo");
    }

    let left = glyph.right() + GLYPH_GAP;
    let room = (right - 10.0 - left).max(0.0);
    let name = name_job(&folder.name, typed, strong, room);
    let galley = ui.painter().layout_job(name);
    let name_width = galley.size().x;
    ui.painter().galley(
        pos2(left, rect.center().y - galley.size().y / 2.0),
        galley,
        strong,
    );
    if typed.is_none() {
        // Recent rows say where the folder is, in the space that remains.
        let parent = Path::new(&folder.path)
            .parent()
            .map(|parent| abbreviate(&parent.to_string_lossy(), home))
            .unwrap_or_default();
        let x = left + name_width + 8.0;
        let room = right - 10.0 - x;
        if room > 24.0 {
            let galley =
                widgets::single_line(ui, &parent, theme::mono(11.0), theme::text_faint(), room);
            ui.painter().galley(
                pos2(x, rect.center().y - galley.size().y / 2.0),
                galley,
                theme::text_faint(),
            );
        }
    }
    pointer_on_hover(ui, &response);
    response
}

/// The folder name, with the part that matches what was typed in bold.
fn name_job(name: &str, typed: Option<&str>, color: Color32, width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let matched = typed
        .filter(|typed| !typed.is_empty() && name.to_lowercase().starts_with(&typed.to_lowercase()))
        .and_then(|typed| name.get(..typed.len()).map(|_| typed.len()))
        .unwrap_or(0);
    let (head, tail) = name.split_at(matched);
    if !head.is_empty() {
        job.append(
            head,
            0.0,
            TextFormat::simple(theme::semibold(13.0), theme::text_strong()),
        );
    }
    job.append(tail, 0.0, TextFormat::simple(theme::body(13.0), color));
    job.wrap = TextWrapping::truncate_at_width(width);
    job
}

fn trailing_text(ui: &Ui, right: f32, y: f32, text: &str) -> f32 {
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), theme::body(11.5), theme::text_faint());
    let left = right - galley.size().x;
    ui.painter().galley(
        pos2(left, y - galley.size().y / 2.0),
        galley,
        theme::text_faint(),
    );
    left
}

/// A quiet tag with the branch glyph and name, ending on `right`.
fn branch_badge(ui: &Ui, right: f32, y: f32, branch: &str) -> f32 {
    let galley = widgets::single_line(ui, branch, theme::mono(10.5), theme::text_muted(), 110.0);
    let width = (5.0 + 10.0 + 4.0 + galley.size().x + 5.0).ceil();
    let rect = Rect::from_min_size(pos2(right - width, (y - 8.5).round()), vec2(width, 17.0));
    ui.painter().rect(
        rect,
        CornerRadius::same(5),
        theme::surface(),
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
    let glyph = Rect::from_min_size(
        pos2(rect.left() + 5.0, rect.center().y - 5.0),
        Vec2::splat(10.0),
    );
    widgets::paint_icon(ui, glyph, Icon::Branch, theme::text_muted());
    ui.painter().galley(
        pos2(glyph.right() + 4.0, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::text_muted(),
    );
    rect.left()
}

pub(super) fn section(ui: &mut Ui, text: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), SECTION), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + 12.0, rect.bottom() - 4.0),
        Align2::LEFT_BOTTOM,
        text.to_uppercase(),
        theme::medium(11.0),
        theme::text_faint(),
    );
}

pub(super) fn quiet_line(ui: &mut Ui, text: &str) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), ROW + 2.0 * LIST_PAD),
        Sense::hover(),
    );
    let response = ui.interact(rect, Id::unique("add-project-status"), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    ui.painter().text(
        pos2(rect.left() + 12.0 + GLYPH + GLYPH_GAP, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        theme::body(12.5),
        theme::text_faint(),
    );
}

/// The field's outline turns red while a problem is shown.
pub(super) fn paint_field_ring(ui: &Ui, field: Rect) {
    let rect = field.expand(1.0);
    let radius = CornerRadius {
        nw: theme::RADIUS_LG,
        ne: theme::RADIUS_LG,
        sw: 0,
        se: 0,
    };
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, theme::danger()),
        StrokeKind::Inside,
    );
}

/// Explains why nothing was added. Returns the suggested folder if it was
/// clicked.
pub(super) fn problem_bar(ui: &mut Ui, problem: &Problem) -> Option<Folder> {
    let body = TextFormat::simple(theme::body(12.0), theme::danger());
    let path = TextFormat::simple(theme::mono(11.5), theme::danger());
    let mut job = LayoutJob::default();
    let mut suggestion = None;
    match problem {
        Problem::Missing {
            path: typed,
            nearest,
        } => {
            job.append("No folder at ", 0.0, body.clone());
            job.append(typed, 0.0, path);
            job.append(".", 0.0, body.clone());
            if let Some(nearest) = nearest {
                job.append(" Did you mean ", 0.0, body.clone());
                let start = job.text.chars().count();
                let mut link = TextFormat::simple(theme::body(12.0), theme::text_strong());
                link.underline = Stroke::new(1.0, theme::text_faint());
                job.append(&nearest.name, 0.0, link);
                suggestion = Some((start, job.text.chars().count(), nearest));
                job.append("?", 0.0, body.clone());
            }
        }
        Problem::NotAFolder(typed) => {
            job.append(typed, 0.0, path);
            job.append(" is a file, not a folder.", 0.0, body.clone());
        }
        Problem::Unreadable(directory) => {
            job.append(
                "Meridian doesn’t have permission to read ",
                0.0,
                body.clone(),
            );
            job.append(directory, 0.0, path);
            job.append(".", 0.0, body.clone());
        }
        Problem::Rejected(message) => {
            job.append(
                &format!("Couldn’t add project: {message}"),
                0.0,
                body.clone(),
            );
        }
        Problem::Failed(message) => {
            job.append(
                &format!("Couldn’t list folders: {message}"),
                0.0,
                body.clone(),
            );
        }
    }
    let width = ui.available_width();
    job.wrap.max_width = width - 12.0 - 13.0 - 8.0 - 12.0;
    let galley = ui.painter().layout_job(job);
    let height = (galley.size().y + 20.0).max(36.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let text = galley.text().to_owned();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text.clone()));
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, theme::danger_wash());
    let glyph = Rect::from_min_size(
        pos2(rect.left() + 12.0, rect.top() + 11.5),
        Vec2::splat(13.0),
    );
    widgets::paint_icon(ui, glyph, Icon::Alert, theme::danger());
    let origin = pos2(glyph.right() + 8.0, rect.top() + 10.0);
    let mut picked = None;
    if let Some((start, end, nearest)) = suggestion {
        let from = galley.pos_from_cursor(CCursor::new(start));
        let to = galley.pos_from_cursor(CCursor::new(end));
        let link = Rect::from_min_max(origin + from.min.to_vec2(), origin + to.max.to_vec2());
        let link = ui.interact(link, Id::unique("add-project-suggestion"), Sense::click());
        link.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Use {}", nearest.name))
        });
        pointer_on_hover(ui, &link);
        if link.clicked() {
            picked = Some(nearest.clone());
        }
    }
    ui.painter().galley(origin, galley, theme::danger());
    picked
}

pub(super) fn footer(ui: &mut Ui, connected: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), FOOTER), Sense::hover());
    let radius = CornerRadius {
        nw: 0,
        ne: 0,
        sw: theme::RADIUS_LG - 1,
        se: theme::RADIUS_LG - 1,
    };
    ui.painter().rect_filled(rect, radius, theme::surface());
    ui.painter().hline(
        rect.x_range(),
        rect.top() + 0.5,
        Stroke::new(1.0, theme::border()),
    );
    let y = rect.center().y;
    let mut x = rect.left() + 12.0;
    let hints: &[(&str, &str)] = if connected {
        &[("↵", "Add"), ("⇥", "Complete"), ("↑↓", "Move")]
    } else {
        &[]
    };
    for (keys, label) in hints {
        x = hint(ui, x, y, keys, label) + 14.0;
    }
    let size = widgets::keycap_size(ui, "esc");
    let label =
        ui.painter()
            .layout_no_wrap("Close".to_owned(), theme::body(11.0), theme::text_faint());
    let start = rect.right() - 12.0 - label.size().x - 5.0 - size.x;
    hint(ui, start, y, "esc", "Close");
}

fn hint(ui: &Ui, x: f32, y: f32, keys: &str, label: &str) -> f32 {
    let size = widgets::keycap_size(ui, keys);
    let cap = Rect::from_min_size(pos2(x, (y - size.y / 2.0).round()), size);
    widgets::paint_keycap(ui, cap, keys);
    let rect = ui.painter().text(
        pos2(cap.right() + 5.0, y),
        Align2::LEFT_CENTER,
        label,
        theme::body(11.0),
        theme::text_faint(),
    );
    rect.right()
}

pub(super) fn pointer_on_hover(ui: &Ui, response: &egui::Response) {
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

/// The welcome page's primary action: a button that also names its
/// shortcut, in the button's own ink.
pub(crate) fn shortcut_button(ui: &mut Ui, label: &str, keys: &str) -> egui::Response {
    let painter = ui.painter();
    let text = painter.layout_no_wrap(label.to_owned(), theme::medium(13.0), theme::on_primary());
    let shortcut_ink = theme::on_primary().gamma_multiply(0.55);
    let (parts, keys_width) = shortcut_parts(ui, keys, shortcut_ink);
    let size = vec2(
        (14.0 + text.size().x + 8.0 + keys_width + 12.0).ceil(),
        widgets::BUTTON_HEIGHT,
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    let radius = CornerRadius::same(theme::RADIUS);
    ui.painter().rect_filled(
        rect,
        radius,
        theme::primary().lerp_to_gamma(theme::primary_hover(), hover),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    let mut x = rect.left() + 14.0;
    let text_width = text.size().x;
    ui.painter().galley(
        pos2(x, rect.center().y - text.size().y / 2.0),
        text,
        theme::on_primary(),
    );
    x += text_width + 8.0;
    for part in parts {
        match part {
            ShortcutPart::Command => {
                let glyph = Rect::from_min_size(pos2(x, rect.center().y - 5.5), Vec2::splat(11.0));
                widgets::paint_icon(ui, glyph, Icon::Command, shortcut_ink);
                x += 11.0;
            }
            ShortcutPart::Text(galley) => {
                let width = galley.size().x;
                ui.painter().galley(
                    pos2(x, rect.center().y - galley.size().y / 2.0),
                    galley,
                    shortcut_ink,
                );
                x += width;
            }
        }
    }
    pointer_on_hover(ui, &response);
    response
}

enum ShortcutPart {
    Command,
    Text(std::sync::Arc<egui::Galley>),
}

fn shortcut_parts(ui: &Ui, keys: &str, color: Color32) -> (Vec<ShortcutPart>, f32) {
    let mut parts = vec![];
    let mut width = 0.0;
    for (index, text) in keys.split('⌘').enumerate() {
        if index > 0 {
            parts.push(ShortcutPart::Command);
            width += 11.0;
        }
        if !text.is_empty() {
            let galley = ui
                .painter()
                .layout_no_wrap(text.to_owned(), theme::medium(11.0), color);
            width += galley.size().x;
            parts.push(ShortcutPart::Text(galley));
        }
    }
    (parts, width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_matched_prefix_is_bold_and_the_rest_is_not() {
        let job = name_job("atlas", Some("AT"), theme::text(), 200.0);
        assert_eq!(job.sections.len(), 2);
        let text = |index: usize| {
            let range = &job.sections[index].byte_range;
            &job.text[range.start.0..range.end.0]
        };
        assert_eq!(text(0), "at");
        assert_eq!(text(1), "las");
        let job = name_job("atlas", Some("zz"), theme::text(), 200.0);
        assert_eq!(job.sections.len(), 1);
        let job = name_job("ätlas", Some("a"), theme::text(), 200.0);
        assert_eq!(job.sections.len(), 1, "no match splits a character");
    }
}
