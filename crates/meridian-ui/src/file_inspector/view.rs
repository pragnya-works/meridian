//! The inspector's chrome: one header aligned with the thread header, a tab
//! bar, and one meta bar. Icons share one inset column, labels share one
//! text column, and trailing controls share one right edge.

use super::changes::{Changes, Revision, Tally};
use super::{
    Content, EditorScan, ImageState, Mode, Selected, code, is_markdown, launch, scan_editors,
    settle_editor,
};
use crate::local_editor::{EditorApp, EditorSet};
use crate::pickers;
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Label, Layout, Margin, Rect, Response, RichText,
    Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};
use egui_commonmark::CommonMarkCache;
use std::path::Path;

pub(super) const INSET: f32 = 16.0;
const HEADER: f32 = 52.0;
pub(super) const TABS: f32 = 40.0;
pub(super) const META: f32 = 32.0;
pub(super) const ROW: f32 = 32.0;
const EDITOR_MAIN_WIDTH: f32 = 36.0;
const EDITOR_WIDTH: f32 = 60.0;
const EDITOR_HEIGHT: f32 = 32.0;
/// Icons sit INSET in; text starts on this shared column.
pub(super) const TEXT_COLUMN: f32 = 44.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HeaderAction {
    None,
    Close,
    Back,
    Refresh,
}

/// Paints the 52pt header, aligned with the thread header so their hairlines
/// read as one continuous line. The list header names the checkout's branch.
pub(super) fn header(
    ui: &mut Ui,
    file: Option<&mut Selected>,
    root: Option<&Path>,
    subtitle: &str,
) -> HeaderAction {
    let mut action = HeaderAction::None;
    band(ui, HEADER, theme::bg(), true, |ui| {
        let rect = ui.max_rect();
        if let Some(file) = &file {
            // File mode: back arrow, then the file name and its folder as one
            // centered block.
            if widgets::icon_button_at(
                ui,
                pos2(rect.left() + INSET + 14.0, rect.center().y),
                Icon::ChevronLeft,
                28.0,
                "Back to changed files",
            )
            .clicked()
            {
                action = HeaderAction::Back;
            }
            let (name, parent) = path_parts(&file.path);
            title_block(
                ui,
                pos2(rect.left() + TEXT_COLUMN + 8.0, rect.center().y),
                name,
                parent,
                &file.path,
                rect.right() - 170.0,
            );
        } else {
            widgets::paint_icon(
                ui,
                Rect::from_center_size(
                    pos2(rect.left() + INSET + 8.0, rect.center().y),
                    vec2(16.0, 16.0),
                ),
                Icon::Branch,
                theme::text_muted(),
            );
            title_block(
                ui,
                pos2(rect.left() + TEXT_COLUMN, rect.center().y),
                "Changes",
                subtitle,
                subtitle,
                rect.right() - 120.0,
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if widgets::icon_button(ui, Icon::Cross, 32.0, "Close file viewer").clicked() {
                action = HeaderAction::Close;
            }
            if let Some(file) = file {
                editor_button(ui, file, root);
            } else if widgets::icon_button(ui, Icon::Refresh, 32.0, "Reread the checkout").clicked()
            {
                action = HeaderAction::Refresh;
            }
        });
    });
    action
}

/// The tab bar sits directly under the header.
pub(super) fn tabs(ui: &mut Ui, file: &mut Selected) {
    band(ui, TABS, theme::bg(), true, |ui| {
        let rect = ui.max_rect();
        let x = rect.left() + TEXT_COLUMN - 12.0;
        let mut rest = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    pos2(x, rect.top()),
                    rect.max - vec2(INSET, 0.0),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        rest.spacing_mut().item_spacing.x = 4.0;
        for (mode, label) in [(Mode::File, "File"), (Mode::Changes, "Changes")] {
            if tab(&mut rest, file.mode == mode, label).clicked() {
                file.mode = mode;
            }
        }
    });
}

/// The 32pt meta bar for file contents, then the contents themselves.
/// Returns true to reload.
pub(super) fn contents(ui: &mut Ui, file: &mut Selected, markdown: &mut CommonMarkCache) -> bool {
    let summary = match &file.content {
        Content::Text {
            lines, truncated, ..
        } => {
            let count = match (lines.len(), file.line) {
                (len, Some(n)) if n <= len => format!("Line {n} of {len}"),
                (1, _) => "1 line".into(),
                (len, _) => format!("{len} lines"),
            };
            let count = if *truncated {
                format!("{count} · truncated")
            } else {
                count
            };
            format!("{count} · Read-only")
        }
        Content::Image(image) => {
            let kind = image
                .media_type
                .strip_prefix("image/")
                .unwrap_or(&image.media_type)
                .trim_start_matches("x-")
                .trim_start_matches("vnd.microsoft.")
                .to_uppercase();
            let size = crate::preview::byte_size(image.size as usize);
            match &image.state {
                ImageState::Ready(_, [width, height]) => {
                    format!("{kind} · {width} × {height} · {size} · Read-only")
                }
                _ => format!("{kind} · {size} · Read-only"),
            }
        }
        _ => "Source preview · Read-only".into(),
    };
    let markdown_text = matches!(file.content, Content::Text { .. }) && is_markdown(&file.path);
    let reload = band(ui, META, theme::surface(), true, |ui| {
        ui.add(Label::new(quiet(summary)).truncate());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let available = !matches!(file.content, Content::Idle | Content::Loading);
            let reload = ui
                .add_enabled_ui(available, |ui| {
                    widgets::icon_button(ui, Icon::Undo, 28.0, "Reload file")
                })
                .inner
                .clicked();
            let contents = if let Content::Text { text, .. } = &file.content {
                Some(text.as_str())
            } else {
                None
            };
            ui.add_enabled_ui(contents.is_some(), |ui| {
                widgets::copy_button(
                    ui,
                    ui.scope_id().with((&file.path, "copy-source")),
                    28.0,
                    contents.unwrap_or_default(),
                    "Copy file contents",
                    "Copied",
                );
            });
            if markdown_text {
                ui.add_space(4.0);
                let id = ui.scope_id().with((&file.path, "markdown-view"));
                if let Some(picked) = widgets::segmented_sized(
                    ui,
                    id,
                    &["Preview", "Raw"],
                    usize::from(file.raw),
                    24.0,
                ) {
                    file.raw = picked == 1;
                }
            }
            reload
        })
        .inner
    });
    match &file.content {
        Content::Idle | Content::Loading => status(ui, None, "Loading file…", ""),
        Content::Unavailable(message) => {
            status(ui, Some(Icon::File), "Preview unavailable", message);
        }
        Content::Error(message) => status(ui, Some(Icon::Alert), "Can’t load file", message),
        Content::Image(image) => match &image.state {
            ImageState::Ready(texture, size) => image_view(ui, &file.path, texture, *size),
            ImageState::Failed(message) => {
                status(ui, Some(Icon::Alert), "Can’t preview image", message);
            }
            // Uploaded before the view draws; nothing to show yet.
            ImageState::Decoded(..) => status(ui, None, "Loading file…", ""),
        },
        Content::Text { text, .. } if markdown_text && !file.raw && !text.trim().is_empty() => {
            ScrollArea::vertical()
                .id_salt((&file.path, "markdown-preview"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    Frame::new()
                        .inner_margin(Margin::same(INSET as i8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            crate::markdown::show(ui, markdown, ("inspector", &file.path), text);
                        });
                });
        }
        Content::Text {
            text,
            lines,
            columns,
            ..
        } if !lines.is_empty() => {
            let reveal = std::mem::take(&mut file.reveal_line);
            code::source(ui, &file.path, text, lines, *columns, file.line, reveal);
        }
        Content::Text { .. } => {
            status(ui, Some(Icon::File), "Empty file", "This file has no text.")
        }
    }
    reload
}

/// The image at its natural size on screen, scaled down to fit the panel
/// width, centered on the code canvas.
fn image_view(ui: &mut Ui, path: &str, texture: &egui::TextureHandle, [width, height]: [u32; 2]) {
    let rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(rect, 0, theme::code());
    ScrollArea::both()
        .id_salt((path, "image"))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin::same(INSET as i8))
                .show(ui, |ui| {
                    let natural = vec2(width as f32, height as f32) / ui.ctx().pixels_per_point();
                    let scale = (ui.available_width() / natural.x).min(1.0);
                    ui.vertical_centered(|ui| {
                        let (name, _) = path_parts(path);
                        let response = ui.add(
                            egui::Image::new(texture)
                                .fit_to_exact_size(natural * scale)
                                .alt_text(name),
                        );
                        ui.painter().rect_stroke(
                            response.rect,
                            0,
                            Stroke::new(1.0, theme::border()),
                            StrokeKind::Outside,
                        );
                    });
                });
        });
}

pub(super) fn diff(ui: &mut Ui, file: &mut Selected, revisions: &[&Revision]) {
    let Some(mut index) = revisions.len().checked_sub(1) else {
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

/// A quiet picker for captured revisions: the current revision with a caret,
/// opening a small menu numbered like "Tool call 2 · Dec 4, 12:00".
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

pub(super) fn changed_files(ui: &mut Ui, changes: &Changes) -> Option<String> {
    if changes.is_empty() {
        status(
            ui,
            Some(Icon::Branch),
            "No captured changes",
            "Files will appear here when Meridian records changes in this thread.",
        );
        return None;
    }
    band(ui, META, theme::surface(), true, |ui| {
        ui.add(
            Label::new(quiet(match changes.len() {
                1 => "1 file in this thread".into(),
                count => format!("{count} files in this thread"),
            }))
            .truncate(),
        );
    });
    let mut selection = None;
    ScrollArea::vertical()
        .id_salt("changed-files")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (path, revisions) in changes {
                let Some(latest) = revisions.last() else {
                    continue;
                };
                if changed_file(ui, path, latest).clicked() {
                    selection = Some(path.clone());
                }
            }
        });
    selection
}

/// One 32pt row: file icon on the shared inset column, name on the shared
/// text column with its folder trailing faintly, counts on the right edge.
fn changed_file(ui: &mut Ui, path: &str, latest: &Revision) -> Response {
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
    let stats = changes_label(latest.tally);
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

pub(super) fn band<R>(
    ui: &mut Ui,
    height: f32,
    fill: Color32,
    separator: bool,
    contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(rect, 0, fill);
    if separator {
        ui.painter().rect_filled(
            Rect::from_min_max(pos2(rect.left(), rect.bottom() - 1.0), rect.max),
            0,
            theme::border(),
        );
    }
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(INSET, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.set_clip_rect(row.clip_rect().intersect(rect));
    contents(&mut row)
}

fn tab(ui: &mut Ui, selected: bool, label: &str) -> Response {
    let width = if label == "File" { 48.0 } else { 76.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(width, TABS), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Tab, ui.is_enabled(), selected, label));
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
    widgets::centered_text(ui, rect, label, theme::medium(13.0), color);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Title and subtitle painted as one vertically centered block, so the pair
/// sits on the header's center line regardless of the buttons beside it.
fn title_block(
    ui: &Ui,
    center: egui::Pos2,
    title: &str,
    subtitle: &str,
    hover: &str,
    max_right: f32,
) {
    let width = (max_right - center.x).max(0.0);
    let painter = ui.painter();
    let title_galley = widgets::single_line(
        ui,
        title,
        theme::semibold(13.5),
        theme::text_strong(),
        width,
    );
    let sub_galley =
        widgets::single_line(ui, subtitle, theme::body(11.5), theme::text_faint(), width);
    let total = title_galley.size().y + 1.0 + sub_galley.size().y;
    let mut y = center.y - total / 2.0;
    let title_height = title_galley.size().y;
    painter.galley(pos2(center.x, y), title_galley, theme::text_strong());
    y += title_height + 1.0;
    if !subtitle.is_empty() {
        painter.galley(pos2(center.x, y), sub_galley, theme::text_faint());
    }
    if !hover.is_empty() {
        let response = ui.interact(
            Rect::from_min_size(
                pos2(center.x, center.y - total / 2.0),
                vec2(width.min(240.0), total),
            ),
            ui.scope_id().with(("title", title)),
            Sense::hover(),
        );
        response.widget_info(|| {
            WidgetInfo::labeled(Role::Label, true, format!("{title} · {subtitle}"))
        });
        response.on_hover_text(hover);
    }
}

pub(super) fn path_parts(path: &str) -> (&str, &str) {
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    let location = if !parent.is_empty() {
        parent
    } else if path.starts_with('/') {
        "/"
    } else {
        "Workspace root"
    };
    (name, location)
}

pub(super) fn quiet(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(theme::body(12.0))
        .color(theme::text_muted())
}

fn revision_label(revision: &Revision, index: usize) -> String {
    match &revision.detail {
        Some(detail) => format!("{} · {detail}", revision.label),
        None => format!(
            "{} {} · {}",
            revision.label,
            index + 1,
            revision.at.format("%b %d, %H:%M")
        ),
    }
}

pub(super) fn changes_label(tally: Tally) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let font = theme::mono(11.5);
    if tally.added > 0 {
        job.append(
            &format!("+{}", tally.added),
            0.0,
            egui::TextFormat::simple(font.clone(), theme::diff_add()),
        );
    }
    if tally.removed > 0 {
        job.append(
            &format!("−{}", tally.removed),
            if tally.added > 0 { 8.0 } else { 0.0 },
            egui::TextFormat::simple(font, theme::diff_del()),
        );
    }
    job
}

pub(super) fn status(ui: &mut Ui, icon: Option<Icon>, title: &str, detail: &str) {
    ScrollArea::vertical().show(ui, |ui| {
        Frame::new()
            .inner_margin(Margin::same(INSET as i8))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add_space(32.0);
                    if let Some(icon) = icon {
                        file_well(ui, icon);
                    } else {
                        widgets::spinner(ui, 24.0, theme::accent());
                    }
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(title)
                            .font(theme::semibold(14.0))
                            .color(theme::text_strong()),
                    );
                    if !detail.is_empty() {
                        ui.add_space(4.0);
                        ui.add_sized(
                            [ui.available_width().min(280.0), 0.0],
                            Label::new(quiet(detail)).halign(Align::Center).wrap(),
                        );
                    }
                });
            });
    });
}

fn file_well(ui: &mut Ui, icon: Icon) {
    let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
    ui.painter().rect(
        rect,
        theme::RADIUS,
        theme::surface(),
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
    widgets::paint_icon(
        ui,
        Rect::from_center_size(rect.center(), vec2(18.0, 18.0)),
        icon,
        theme::text_muted(),
    );
}

fn editor_button(ui: &mut Ui, file: &mut Selected, root: Option<&Path>) {
    settle_editor(file);
    settle_editor_scan(file);
    settle_editor_refresh(file);
    ensure_editor_textures(ui, file);
    if let Some(root) = root {
        if matches!(file.editors, EditorScan::Idle) {
            file.editors =
                EditorScan::Loading(scan_editors(ui.ctx(), root.to_owned(), file.path.clone()));
        } else if matches!(file.editors, EditorScan::Ready(_))
            && file.editor_revalidate
            && file.editor_refresh.is_none()
        {
            file.editor_revalidate = false;
            file.editor_refresh = Some(scan_editors(ui.ctx(), root.to_owned(), file.path.clone()));
        }
    }

    let Some(root) = root else {
        let response = ui
            .add_enabled_ui(false, |ui| {
                widgets::icon_button(ui, Icon::Code, 32.0, "Open in IDE")
            })
            .inner;
        response.on_disabled_hover_text("Open in IDE is available for locally hosted workspaces.");
        return;
    };

    let picked = match &file.editors {
        EditorScan::Ready(editors) => editor_split(
            ui,
            &file.editor_textures,
            editors,
            file.editor.is_none(),
            &file.path,
        ),
        EditorScan::Loading(_) | EditorScan::Idle => {
            editor_split_placeholder(ui, &file.path, "Loading local editors");
            None
        }
        EditorScan::Failed => {
            editor_split_placeholder(
                ui,
                &file.path,
                "No local editor is registered for this file",
            )
            .on_hover_text("No local editor is registered for this file.");
            None
        }
    };

    if let Some(index) = picked
        && let EditorScan::Ready(editors) = &file.editors
        && let Some(editor) = editors.apps.get(index).cloned()
    {
        file.editor_error = None;
        file.editor = Some(launch(
            ui.ctx(),
            root.to_owned(),
            file.path.clone(),
            file.line,
            editor,
        ));
    }
}

fn ensure_editor_textures(ui: &Ui, file: &mut Selected) {
    if file.editors_dirty {
        file.editor_textures.clear();
    }
    let missing = match &file.editors {
        EditorScan::Ready(editors) => editors
            .apps
            .iter()
            .filter(|editor| {
                editor.icon.is_some() && !file.editor_textures.contains_key(&editor.id)
            })
            .map(|editor| (editor.id.clone(), editor.icon.clone()))
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    for (id, icon) in missing {
        if let Some(icon) = icon {
            file.editor_textures.insert(
                id.clone(),
                ui.ctx().load_texture(
                    format!("editor icon:{id}"),
                    icon,
                    egui::TextureOptions::LINEAR,
                ),
            );
        }
    }
}

fn settle_editor_scan(file: &mut Selected) {
    let result = match &file.editors {
        EditorScan::Loading(receiver) => match receiver.try_recv() {
            Ok(result) => Some(result),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                file.editors = EditorScan::Failed;
                None
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
        },
        _ => None,
    };
    let Some(result) = result else { return };
    match result {
        Ok(editors) => {
            file.editors = EditorScan::Ready(editors);
            file.editors_dirty = true;
        }
        Err(_) => file.editors = EditorScan::Failed,
    }
}

fn settle_editor_refresh(file: &mut Selected) {
    let result = file
        .editor_refresh
        .as_ref()
        .and_then(|receiver| match receiver.try_recv() {
            Ok(result) => Some(Some(result)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(None),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
        });
    let Some(result) = result else { return };
    file.editor_refresh = None;
    if let Some(Ok(editors)) = result {
        file.editors = EditorScan::Ready(editors);
        file.editors_dirty = true;
    }
}

fn paint_editor_shell(ui: &Ui, rect: Rect, split: f32, main_hover: f32, menu_hover: f32) {
    let radius = CornerRadius::same(theme::RADIUS);
    let main_rect = Rect::from_min_size(rect.min, vec2(EDITOR_MAIN_WIDTH, rect.height()));
    let menu_rect = Rect::from_min_max(pos2(split, rect.top()), rect.max);
    ui.painter().rect_filled(rect, radius, theme::raised());
    ui.painter().with_clip_rect(main_rect).rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), main_hover),
    );
    ui.painter().with_clip_rect(menu_rect).rect_filled(
        rect,
        radius,
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), menu_hover),
    );
    ui.painter().line_segment(
        [
            pos2(split, rect.top() + 7.0),
            pos2(split, rect.bottom() - 7.0),
        ],
        Stroke::new(1.0, theme::border_strong()),
    );
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, theme::border_strong()),
        StrokeKind::Inside,
    );
    ui.painter().line_segment(
        [
            pos2(rect.left() + radius.nw as f32 + 1.0, rect.top() + 1.0),
            pos2(rect.right() - radius.ne as f32 - 1.0, rect.top() + 1.0),
        ],
        Stroke::new(1.0, Color32::from_white_alpha(10)),
    );
}

/// The loading and empty states keep the exact dimensions of the finished
/// split control. Showing a wider temporary button here makes the header jump
/// for one frame before discovery answers.
fn editor_split_placeholder(ui: &mut Ui, path: &str, label: &str) -> Response {
    let size = vec2(EDITOR_WIDTH, EDITOR_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let response = ui.interact(
        rect,
        ui.scope_id().with((path, "editor-loading")),
        Sense::hover(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, false, label));
    let split = rect.left() + EDITOR_MAIN_WIDTH;
    paint_editor_shell(ui, rect, split, 0.0, 0.0);
    widgets::paint_icon(
        ui,
        Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), Vec2::splat(18.0)),
        Icon::Code,
        theme::text_faint(),
    );
    widgets::paint_icon(
        ui,
        Rect::from_center_size(pos2(split + 12.0, rect.center().y), Vec2::splat(13.0)),
        Icon::ChevronDown,
        theme::text_faint(),
    );
    response
}

fn editor_split(
    ui: &mut Ui,
    textures: &std::collections::HashMap<String, egui::TextureHandle>,
    editors: &EditorSet,
    enabled: bool,
    path: &str,
) -> Option<usize> {
    let size = vec2(EDITOR_WIDTH, EDITOR_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let split = rect.left() + EDITOR_MAIN_WIDTH;
    let main_rect = Rect::from_min_size(rect.min, vec2(EDITOR_MAIN_WIDTH, rect.height()));
    let menu_rect = Rect::from_min_max(pos2(split, rect.top()), rect.max);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let main = ui.interact(main_rect, ui.scope_id().with((path, "editor-main")), sense);
    let menu = ui.interact(menu_rect, ui.scope_id().with((path, "editor-menu")), sense);
    let default = editors.default_app()?;
    let open_label = format!("Open in {}", default.name);
    main.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &open_label));
    menu.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, "Choose editor"));

    let open = egui::Popup::is_id_open(ui.ctx(), pickers::popover_id(&menu));
    let main_hover = widgets::ease(ui, main.id.with("hover"), enabled && main.hovered());
    let menu_hover = widgets::ease(
        ui,
        menu.id.with("hover"),
        enabled && (menu.hovered() || open),
    );
    paint_editor_shell(ui, rect, split, main_hover, menu_hover);

    let icon_rect = Rect::from_center_size(main_rect.center(), Vec2::splat(18.0));
    if let Some(texture) = textures.get(&default.id) {
        egui::Image::new(texture)
            .fit_to_exact_size(Vec2::splat(18.0))
            .paint_at(ui, icon_rect);
    } else {
        widgets::paint_icon(ui, icon_rect, Icon::Code, theme::text());
    }
    let turned = widgets::ease(ui, menu.id.with("open"), open);
    widgets::icon_image(Icon::ChevronDown)
        .tint(if enabled {
            theme::text_muted()
        } else {
            theme::text_faint()
        })
        .rotate(std::f32::consts::PI * turned, Vec2::splat(0.5))
        .paint_at(
            ui,
            Rect::from_center_size(menu_rect.center(), Vec2::splat(13.0)),
        );
    if enabled && (main.hovered() || menu.hovered()) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let mut picked = main
        .clicked()
        .then(|| editors.default.min(editors.apps.len() - 1));
    pickers::popover(&menu)
        .width(264.0)
        .align(egui::RectAlign::BOTTOM_END)
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            editor_menu_heading(ui, path);
            for (index, editor) in editors.apps.iter().enumerate() {
                if editor_menu_item(ui, textures, editor, index == editors.default).clicked() {
                    picked = Some(index);
                    ui.close();
                }
            }
        });
    picked.filter(|_| enabled)
}

fn editor_menu_heading(ui: &mut Ui, path: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        "OPEN WITH",
        theme::medium(10.0),
        theme::text_faint(),
    );
    if let Some(extension) = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
    {
        let text = format!(".{extension}");
        let galley = ui
            .painter()
            .layout_no_wrap(text, theme::medium(10.0), theme::text_muted());
        let size = galley.size() + vec2(12.0, 6.0);
        let chip = Rect::from_center_size(
            pos2(rect.right() - 10.0 - size.x / 2.0, rect.center().y),
            size,
        );
        ui.painter()
            .rect_filled(chip, CornerRadius::same(6), theme::surface_hover());
        ui.painter().rect_stroke(
            chip,
            CornerRadius::same(6),
            Stroke::new(1.0, theme::border()),
            StrokeKind::Inside,
        );
        ui.painter().galley(
            chip.center() - galley.size() / 2.0,
            galley,
            theme::text_muted(),
        );
    }
}

fn editor_menu_item(
    ui: &mut Ui,
    textures: &std::collections::HashMap<String, egui::TextureHandle>,
    editor: &EditorApp,
    default: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    let label = format!("Open in {}", editor.name);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), &label));
    let hover = widgets::ease(
        ui,
        response.id.with("hover"),
        response.hovered() || response.has_focus(),
    );
    let fill = if default {
        theme::accent_wash().lerp_to_gamma(theme::surface_hover(), hover * 0.45)
    } else {
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS), fill);
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + 10.0 + 9.0, rect.center().y),
        Vec2::splat(18.0),
    );
    if let Some(texture) = textures.get(&editor.id) {
        egui::Image::new(texture)
            .fit_to_exact_size(Vec2::splat(18.0))
            .paint_at(ui, icon_rect);
    } else {
        widgets::paint_icon(ui, icon_rect, Icon::Code, theme::text_muted());
    }
    ui.painter().text(
        pos2(rect.left() + 40.0, rect.center().y),
        Align2::LEFT_CENTER,
        &editor.name,
        theme::body(13.0),
        theme::text(),
    );
    let meta = if default {
        "Default"
    } else if editor.agent {
        "IDE · Agent"
    } else {
        "IDE"
    };
    ui.painter().text(
        pos2(rect.right() - 10.0, rect.center().y),
        Align2::RIGHT_CENTER,
        meta,
        theme::body(11.0),
        if default {
            theme::accent()
        } else {
            theme::text_faint()
        },
    );
    if response.hovered() && ui.is_enabled() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// The editor error banner sits between the header and the tabs.
pub(super) fn editor_error(ui: &mut Ui, file: &Selected) {
    if let Some(error) = &file.editor_error {
        Frame::new()
            .fill(theme::danger_wash())
            .inner_margin(Margin::symmetric(INSET as i8, 8))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.add(
                    Label::new(
                        RichText::new(format!("Couldn’t open in IDE. {error}"))
                            .font(theme::body(12.0))
                            .color(theme::danger()),
                    )
                    .wrap(),
                );
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Shape;
    use egui_kittest::kittest::Queryable;

    fn editor(name: &str, agent: bool) -> EditorApp {
        EditorApp {
            id: format!("test.{name}"),
            name: name.into(),
            bundle_id: None,
            app_path: None,
            executables: &[],
            agent,
            goto: false,
            icon: None,
        }
    }

    fn editors(count: usize, default: usize) -> EditorSet {
        EditorSet {
            default,
            apps: (0..count)
                .map(|index| editor(&format!("Editor {index}"), index % 2 == 0))
                .collect(),
        }
    }

    fn selected(path: &str, editors: EditorSet) -> Selected {
        Selected {
            path: path.into(),
            source: None,
            line: None,
            reveal_line: false,
            mode: Mode::File,
            raw: false,
            content: Content::Idle,
            reloading: false,
            editor: None,
            editor_error: None,
            editors: EditorScan::Ready(editors),
            editor_refresh: None,
            editor_revalidate: false,
            editors_dirty: false,
            editor_textures: std::collections::HashMap::new(),
        }
    }

    fn open_editor_menu(
        path: &str,
        editors: EditorSet,
    ) -> egui_kittest::Harness<'static, Selected> {
        let mut styled = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(420.0, 260.0))
            .build_ui_state(
                move |ui, file: &mut Selected| {
                    if !styled {
                        theme::install(ui.ctx());
                        egui_extras::install_image_loaders(ui.ctx());
                        styled = true;
                        ui.ctx().request_discard("installing fonts");
                        return;
                    }
                    editor_button(ui, file, Some(Path::new("/tmp")));
                },
                selected(path, editors),
            );
        harness.run();
        harness
            .get_by_role_and_label(Role::Button, "Choose editor")
            .click();
        harness.run();
        harness.run();
        harness
    }

    fn text_pos(harness: &egui_kittest::Harness<'_, Selected>, label: &str) -> Option<egui::Pos2> {
        harness
            .output()
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Text(text) if text.galley.job.text == label => Some(text.pos),
                _ => None,
            })
    }

    fn menu_popup_rect(harness: &egui_kittest::Harness<'_, Selected>, row: Rect) -> Rect {
        harness
            .ctx
            .memory(|memory| {
                memory
                    .areas()
                    .visible_layer_ids()
                    .into_iter()
                    .filter(|layer| layer.order == egui::Order::Foreground)
                    .filter_map(|layer| memory.area_rect(layer.id))
                    .find(|rect| rect.contains_rect(row))
            })
            .expect("the editor menu surface was not painted")
    }

    fn menu_row_rect(harness: &egui_kittest::Harness<'_, Selected>, name: &str) -> Rect {
        let label = format!("Open in {name}");
        harness
            .query_all_by_role_and_label(Role::Button, &label)
            .map(|node| node.rect())
            .filter(|rect| rect.width() > 100.0)
            .max_by(|a, b| a.bottom().total_cmp(&b.bottom()))
            .unwrap_or_else(|| panic!("the menu row for {name} is missing"))
    }

    fn assert_menu_ends_after_rows(harness: &egui_kittest::Harness<'_, Selected>) {
        let EditorScan::Ready(editors) = &harness.state().editors else {
            panic!("the editor scan did not stay ready")
        };
        for editor in &editors.apps {
            assert!(
                text_pos(harness, &editor.name).is_some(),
                "{} was not painted",
                editor.name
            );
        }
        let last = &editors.apps.last().unwrap().name;
        let row = menu_row_rect(harness, last);
        let popup = menu_popup_rect(harness, row);
        let side_inset = popup.right() - row.right();
        let bottom_inset = popup.bottom() - row.bottom();
        assert!(
            (bottom_inset - side_inset).abs() <= 0.5,
            "menu bottom inset {bottom_inset} differs from its side inset {side_inset}, so a footer section is present"
        );
        let last_text = text_pos(harness, last).unwrap();
        assert!(
            text_pos(harness, "Open once · Mac default unchanged").is_none(),
            "the footer text is still painted"
        );
        assert!(
            harness
                .query_by_label("Open once · Mac default unchanged")
                .is_none(),
            "the footer text is still accessible"
        );
        let separator_below_rows = harness
            .output()
            .shapes
            .iter()
            .any(|entry| match &entry.shape {
                Shape::LineSegment { points, .. } => {
                    (points[0].y - points[1].y).abs() < 0.01
                        && (points[0].x - points[1].x).abs() > row.width() * 0.5
                        && points[0].y > last_text.y
                }
                _ => false,
            });
        assert!(
            !separator_below_rows,
            "a footer separator is still painted below the editor rows"
        );
    }

    #[test]
    fn editor_menu_ends_after_the_editor_rows_for_file_types_and_editor_sets() {
        for (path, count, default) in [
            ("src/main.rs", 3, 0),
            ("Makefile", 1, 0),
            (".env", 2, 1),
            ("docs/guide.md", 4, 2),
            ("assets/logo.png", 2, 0),
        ] {
            let harness = open_editor_menu(path, editors(count, default));
            assert_menu_ends_after_rows(&harness);
        }
    }
}
