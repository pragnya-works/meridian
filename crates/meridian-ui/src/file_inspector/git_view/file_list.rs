use super::CHECKBOX;
use crate::file_inspector::git::Git;
use crate::file_inspector::view::{
    INSET, META, ROW, TEXT_COLUMN, band, changes_label, path_parts, quiet, status,
};
use crate::theme;
use crate::widgets::{self, Icon};
use egui::{
    Align, Color32, CornerRadius, Label, Layout, Rect, Response, Role, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use meridian_server::git::{DiffFile, DiffScope, FileChange};

pub(crate) enum ListAction {
    Open(String),
    Toggle(String),
    ToggleAll,
}

pub(crate) fn file_list(ui: &mut Ui, git: &Git, scope: DiffScope) -> Option<ListAction> {
    if let Some(error) = &git.status.error {
        status(ui, Some(Icon::Branch), "Source control unavailable", error);
        return None;
    }
    let loaded = match scope {
        DiffScope::Uncommitted => &git.uncommitted,
        DiffScope::Branch => &git.branch,
    };
    if let Some(error) = &loaded.error {
        status(ui, Some(Icon::Alert), "Can’t read changes", error);
        return None;
    }
    let Some(diff) = &loaded.value else {
        if scope == DiffScope::Branch && git.status.value.as_ref().is_some_and(|s| s.base.is_none())
        {
            status(
                ui,
                Some(Icon::Branch),
                "No base branch",
                "Meridian compares against the remote’s default branch, or main or master. \
                 None exists in this repository yet.",
            );
        } else {
            status(ui, None, "Reading the checkout…", "");
        }
        return None;
    };
    if diff.files.is_empty() {
        match scope {
            DiffScope::Uncommitted => status(
                ui,
                Some(Icon::Check),
                "Working tree clean",
                "Everything in this checkout is committed.",
            ),
            DiffScope::Branch => {
                let against = diff.against.as_deref().unwrap_or("the base branch");
                status(
                    ui,
                    Some(Icon::Branch),
                    "Nothing to review yet",
                    &format!(
                        "This branch has no commits that {against} doesn’t have. Commit to start one."
                    ),
                );
            }
        }
        return None;
    }
    let mut action = None;
    let tally = diff.files.iter().fold(
        crate::file_inspector::changes::Tally::default(),
        |mut tally, file| {
            tally.added += file.added as usize;
            tally.removed += file.removed as usize;
            tally
        },
    );
    band(ui, META, theme::surface(), true, |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let summary = match scope {
            DiffScope::Uncommitted => {
                let included = git.included().len();
                let all = diff.files.len();
                let state = match included {
                    0 => Check::Off,
                    n if n == all => Check::On,
                    _ => Check::Mixed,
                };
                if checkbox(ui, state, "Include every file").clicked() {
                    action = Some(ListAction::ToggleAll);
                }
                if included == all {
                    format!("{} changed but not saved in Git yet", files_label(all))
                } else {
                    format!("{included} of {all} files")
                }
            }
            DiffScope::Branch => {
                let status = git.status.value.as_ref();
                let base = status.and_then(|status| status.base.as_ref());
                format!(
                    "{} saved in Git on this branch, but not in {} yet",
                    files_label(diff.files.len()),
                    base.map_or("the base branch", |base| base.name.as_str())
                )
            }
        };
        let summary = if diff.truncated {
            format!("{summary} · patch cut at 2 MiB")
        } else {
            summary
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(Label::new(changes_label(tally)));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(quiet(summary)).truncate());
            });
        });
    });
    ScrollArea::vertical()
        .id_salt(("git-files", scope_name(scope)))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for file in &diff.files {
                let included = !git.excluded.contains(&file.path);
                let toggled = |toggle: bool| toggle.then(|| ListAction::Toggle(file.path.clone()));
                let (row, toggle) = file_row(
                    ui,
                    file,
                    (scope == DiffScope::Uncommitted).then_some(included),
                );
                if let Some(toggle) = toggled(toggle) {
                    action = Some(toggle);
                } else if row.clicked() {
                    action = Some(ListAction::Open(file.path.clone()));
                }
            }
            ui.add_space(8.0);
        });
    action
}

fn scope_name(scope: DiffScope) -> &'static str {
    match scope {
        DiffScope::Uncommitted => "uncommitted",
        DiffScope::Branch => "branch",
    }
}

fn files_label(count: usize) -> String {
    plural(count as u32, "file")
}

pub(super) fn plural(count: u32, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

fn file_row(ui: &mut Ui, file: &DiffFile, included: Option<bool>) -> (Response, bool) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), &file.path));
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
    let lead = pos2(rect.left() + INSET + 8.0, rect.center().y);
    let mut toggled = false;
    match included {
        Some(included) => {
            let check = Rect::from_center_size(lead, vec2(CHECKBOX + 8.0, ROW));
            let toggle = ui.interact(check, response.id.with("include"), Sense::click());
            let label = format!("Include {}", file.path);
            toggle.widget_info(|| {
                WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), included, &label)
            });
            paint_checkbox(
                ui,
                Rect::from_center_size(lead, vec2(CHECKBOX, CHECKBOX)),
                if included { Check::On } else { Check::Off },
                toggle.hovered(),
            );
            toggled = toggle
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(if included {
                    "Leave out of the commit"
                } else {
                    "Include in the commit"
                })
                .clicked();
        }
        None => widgets::paint_icon(
            ui,
            Rect::from_center_size(lead, vec2(15.0, 15.0)),
            Icon::File,
            theme::text_faint(),
        ),
    }
    let painter = ui.painter().with_clip_rect(rect);
    let (letter, letter_color) = change_letter(file.change);
    let letter_galley =
        ui.painter()
            .layout_no_wrap(letter.to_owned(), theme::mono(11.5), letter_color);
    let right = rect.right() - INSET;
    painter.galley(
        pos2(
            right - letter_galley.size().x,
            rect.center().y - letter_galley.size().y / 2.0,
        ),
        letter_galley.clone(),
        letter_color,
    );
    let stats_right = right - letter_galley.size().x - 10.0;
    let stats = if file.binary {
        let mut job = egui::text::LayoutJob::default();
        job.append(
            "binary",
            0.0,
            egui::TextFormat::simple(theme::mono(11.5), theme::text_faint()),
        );
        job
    } else {
        changes_label(crate::file_inspector::changes::Tally {
            added: file.added as usize,
            removed: file.removed as usize,
        })
    };
    let stats_galley = ui.fonts_mut(|fonts| fonts.layout_job(stats));
    let stats_width = stats_galley.size().x;
    painter.galley(
        pos2(
            stats_right - stats_width,
            rect.center().y - stats_galley.size().y / 2.0,
        ),
        stats_galley,
        theme::text_muted(),
    );
    let (name, parent) = path_parts(&file.path);
    let x = rect.left() + TEXT_COLUMN;
    let limit = stats_right - stats_width - 12.0;
    let name_color = if included == Some(false) {
        theme::text_faint()
    } else {
        theme::text()
    };
    let name_galley = widgets::single_line(
        ui,
        name,
        theme::medium(13.0),
        name_color,
        (limit - x).max(0.0),
    );
    let name_width = name_galley.size().x;
    painter.galley(
        pos2(x, rect.center().y - name_galley.size().y / 2.0),
        name_galley,
        name_color,
    );
    let trail = match &file.previous_path {
        Some(previous) => format!("← {previous}"),
        None if parent != "Workspace root" => parent.to_owned(),
        None => String::new(),
    };
    if !trail.is_empty() {
        let folder_x = x + name_width + 6.0;
        let galley = widgets::single_line(
            ui,
            &trail,
            theme::body(12.0),
            theme::text_faint(),
            (limit - folder_x).max(0.0),
        );
        painter.galley(
            pos2(folder_x, rect.center().y - galley.size().y / 2.0),
            galley,
            theme::text_faint(),
        );
    }
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("{} · {}", file.path, change_name(file.change)));
    (response, toggled)
}

fn change_letter(change: FileChange) -> (&'static str, Color32) {
    match change {
        FileChange::Added => ("A", theme::diff_add()),
        FileChange::Modified => ("M", theme::warning()),
        FileChange::Deleted => ("D", theme::diff_del()),
        FileChange::Renamed => ("R", theme::text_muted()),
        FileChange::Copied => ("C", theme::text_muted()),
        FileChange::TypeChanged => ("T", theme::text_muted()),
    }
}

fn change_name(change: FileChange) -> &'static str {
    match change {
        FileChange::Added => "Added",
        FileChange::Modified => "Modified",
        FileChange::Deleted => "Deleted",
        FileChange::Renamed => "Renamed",
        FileChange::Copied => "Copied",
        FileChange::TypeChanged => "Type changed",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Check {
    On,
    Off,
    Mixed,
}

pub(super) fn checkbox(ui: &mut Ui, state: Check, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(CHECKBOX, CHECKBOX), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), state == Check::On, label)
    });
    paint_checkbox(ui, rect, state, response.hovered());
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}

fn paint_checkbox(ui: &Ui, rect: Rect, state: Check, hovered: bool) {
    let radius = CornerRadius::same(4);
    match state {
        Check::Off => {
            let edge = if hovered {
                theme::text_faint()
            } else {
                theme::border_strong()
            };
            ui.painter().rect(
                rect,
                radius,
                theme::code(),
                Stroke::new(1.0, edge),
                StrokeKind::Inside,
            );
        }
        Check::On | Check::Mixed => {
            ui.painter().rect_filled(rect, radius, theme::accent());
            if state == Check::On {
                widgets::paint_icon(ui, rect.shrink(2.0), Icon::Check, theme::on_primary());
            } else {
                ui.painter().rect_filled(
                    Rect::from_center_size(rect.center(), vec2(8.0, 2.0)),
                    1,
                    theme::on_primary(),
                );
            }
        }
    }
}
