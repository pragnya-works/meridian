//! The source-control side of the inspector: the source tabs, the Git file
//! lists, the dock that commits, pushes and opens pull requests, and the
//! dialogs those actions ask through.

use super::git::{self, Confirm, Draft, Git, Source};
use super::view::{
    INSET, META, ROW, TABS, TEXT_COLUMN, band, changes_label, path_parts, quiet, status,
};
use crate::client::ClientCommand;
use crate::emoji::cluster::{self, Editable, Field};
use crate::theme;
use crate::widgets::{self, ButtonKind, Icon};
use egui::{
    Align, Color32, CornerRadius, Frame, Key, KeyboardShortcut, Label, Layout, Margin, Modifiers,
    Rect, Response, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder,
    WidgetInfo, pos2, vec2,
};
use meridian_core::domain::ThreadState;
use meridian_core::git::{GitAction, GitFailureKind, GitOperation, GitOperationStatus};
use meridian_core::ids::ThreadId;
use meridian_server::git::{DiffFile, DiffScope, FileChange, GitStatus};

const CHECKBOX: f32 = 14.0;

/// The source tabs under the list header: what each turn changed, what is
/// not committed yet, and what the branch adds to its base.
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

pub(super) enum ListAction {
    Open(String),
    Toggle(String),
    ToggleAll,
}

/// The uncommitted or branch files, or the state that explains why there
/// are none.
pub(super) fn file_list(ui: &mut Ui, git: &Git, scope: DiffScope) -> Option<ListAction> {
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
    let tally = diff
        .files
        .iter()
        .fold(super::changes::Tally::default(), |mut tally, file| {
            tally.added += file.added as usize;
            tally.removed += file.removed as usize;
            tally
        });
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
                    files_label(all)
                } else {
                    format!("{included} of {all} files")
                }
            }
            DiffScope::Branch => {
                // From the diff's own reply: a status reread lands first,
                // and its count would run ahead of the files shown.
                let commits = diff.commits.unwrap_or_default();
                let against = diff.against.as_deref().unwrap_or("base");
                format!(
                    "{} · {} ahead of {against}",
                    files_label(diff.files.len()),
                    plural(commits, "commit")
                )
            }
        };
        let summary = if diff.truncated {
            format!("{summary} · patch cut at 2 MiB")
        } else {
            summary
        };
        ui.add(Label::new(quiet(summary)).truncate());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(Label::new(changes_label(tally)));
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

fn plural(count: u32, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// One 32pt file row. The leading column holds the include checkbox for
/// uncommitted files and a file glyph otherwise; the change letter closes
/// the row. Returns the row and whether the checkbox was clicked.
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
        changes_label(super::changes::Tally {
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
enum Check {
    On,
    Off,
    Mixed,
}

fn checkbox(ui: &mut Ui, state: Check, label: &str) -> Response {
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

/// Everything the dock needs about the thread.
pub(super) struct Dock<'a> {
    pub thread_id: &'a ThreadId,
    pub state: &'a ThreadState,
    pub connected: bool,
}

/// The source-control dock under the list: the newest operation, the
/// commit composer and the sync actions.
pub(super) fn dock(ui: &mut Ui, git: &mut Git, dock: Dock<'_>, commands: &mut Vec<ClientCommand>) {
    let Some(status) = git.status.value.clone() else {
        return;
    };
    let busy = git::busy(dock.state, git) || !dock.connected;
    Frame::new()
        .fill(theme::surface())
        .inner_margin(Margin {
            left: INSET as i8,
            right: INSET as i8,
            top: 12,
            bottom: 14,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 10.0;
            if let Some(refused) = git.refused.clone() {
                if notice(ui, Tone::Danger, "Couldn’t start", &refused, &[]).dismissed {
                    git.refused = None;
                }
            } else if let Some(operation) = git::latest(dock.state, git).cloned() {
                operation_notice(ui, git, &operation, dock.thread_id, commands);
            }
            let uncommitted = git
                .uncommitted
                .value
                .as_ref()
                .is_some_and(|diff| !diff.files.is_empty());
            if git.source == Source::Uncommitted && uncommitted {
                composer(ui, git, &dock, busy, commands);
            }
            actions(ui, git, &status, &dock, busy, uncommitted, commands);
        });
}

fn composer(
    ui: &mut Ui,
    git: &mut Git,
    dock: &Dock<'_>,
    busy: bool,
    commands: &mut Vec<ClientCommand>,
) {
    let id = ui.make_persistent_id(("commit-message", dock.thread_id));
    let drafting = git.commit_draft.running();
    let mut submit = false;
    Frame::new()
        .fill(theme::code())
        .stroke(Stroke::new(
            1.0,
            if ui.memory(|memory| memory.has_focus(id)) {
                theme::border_strong()
            } else {
                theme::border()
            },
        ))
        .corner_radius(theme::RADIUS)
        .inner_margin(Margin {
            left: 10,
            right: 6,
            top: 8,
            bottom: 6,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            ScrollArea::vertical()
                .id_salt(("commit-message-scroll", dock.thread_id))
                .max_height(148.0)
                .show(ui, |ui| {
                    let hint = if drafting {
                        "The agent is drafting a message…"
                    } else {
                        "Commit message"
                    };
                    let mut buffer = Editable(&mut git.message);
                    let field = TextEdit::multiline(&mut buffer)
                        .id(id)
                        .frame(Frame::NONE)
                        .margin(Margin::ZERO)
                        .font(theme::body(13.0))
                        .text_color(theme::text_strong())
                        .hint_text(RichText::new(hint).color(theme::text_faint()))
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .interactive(!drafting);
                    let output = cluster::show(ui, field);
                    output.response.widget_info(|| {
                        WidgetInfo::labeled(Role::MultilineTextInput, true, "Commit message")
                    });
                    if output.response.changed() {
                        git.commit_edited = true;
                    }
                    if output.response.has_focus()
                        && ui.input_mut(|input| {
                            input.consume_shortcut(&KeyboardShortcut::new(
                                Modifiers::COMMAND,
                                Key::Enter,
                            ))
                        })
                    {
                        submit = true;
                    }
                });
            let included = git.included().len();
            let working = git::agent_working(dock.state);
            let blocked = if working {
                Some("The agent is editing files. Commit when the turn finishes.")
            } else if git.message.trim().is_empty() {
                Some("Write a commit message first.")
            } else if included == 0 {
                Some("Choose at least one file to commit.")
            } else {
                None
            };
            ui.horizontal(|ui| {
                ui.set_height(28.0);
                ui.spacing_mut().item_spacing.x = 6.0;
                let label = if drafting { "Drafting…" } else { "Draft" };
                let enabled = !drafting && dock.connected && !git.included().is_empty();
                let draft = ui
                    .add_enabled_ui(enabled, |ui| small_button(ui, label))
                    .inner
                    .on_hover_text("Have the thread’s agent write a message from the diff and the conversation");
                if draft.clicked() {
                    git.draft_commit(dock.thread_id, commands);
                }
                if let Draft::Failed(error) = &git.commit_draft {
                    ui.add(
                        Label::new(
                            RichText::new(error)
                                .font(theme::body(11.5))
                                .color(theme::danger()),
                        )
                        .truncate(),
                    );
                } else {
                    let subject = git.message.lines().next().unwrap_or_default().chars().count();
                    if subject > 72 {
                        ui.label(
                            RichText::new(format!("Subject is {subject} characters; 72 reads best"))
                                .font(theme::body(11.5))
                                .color(theme::warning()),
                        );
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = match included {
                        1 => "Commit 1 file".to_owned(),
                        n => format!("Commit {n} files"),
                    };
                    let response = ui
                        .add_enabled_ui(!busy && blocked.is_none(), |ui| {
                            widgets::button(ui, ButtonKind::Primary, None, &label)
                        })
                        .inner;
                    let response = match blocked {
                        Some(reason) => response.on_disabled_hover_text(reason),
                        None => response.on_hover_ui(|ui| {
                            ui.horizontal(|ui| {
                                ui.label("Commit");
                                widgets::keycap(ui, "⌘ ↵");
                            });
                        }),
                    };
                    if response.clicked() || (submit && !busy && blocked.is_none()) {
                        let action = git.commit_action();
                        git.start(dock.thread_id, action, false, commands);
                    }
                });
            });
        });
}

/// A compact ghost button for controls inside a field.
fn small_button(ui: &mut Ui, label: &str) -> Response {
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), theme::medium(12.0), theme::text_muted());
    let (rect, response) =
        ui.allocate_exact_size(vec2(galley.size().x + 20.0, 24.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), label));
    let hover = widgets::ease(ui, response.id.with("hover"), response.hovered());
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS_SM),
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_hover(), hover),
    );
    let color = if ui.is_enabled() {
        theme::text_muted().lerp_to_gamma(theme::text_strong(), hover)
    } else {
        theme::text_faint()
    };
    ui.painter().galley(
        pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme::RADIUS_SM),
            Stroke::new(1.0, theme::accent()),
            StrokeKind::Inside,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Whether a pull request Meridian opened at `opened_at` is still open.
fn still_open(
    status: Option<&GitStatus>,
    opened_at: Option<&str>,
    pull_request: &meridian_core::git::PullRequestRef,
) -> bool {
    match status.and_then(|status| status.host_branch.as_ref()) {
        Some(host) => host
            .open_pull_request
            .as_ref()
            .is_some_and(|open| open.number == pull_request.number),
        None => match (opened_at, status.and_then(|status| status.head.as_deref())) {
            (Some(opened_at), Some(head)) => opened_at == head,
            _ => true,
        },
    }
}

/// The narrowest the sync line may get beside the buttons.
const SYNC_LINE_MIN: f32 = 160.0;

/// The sync line: where the branch stands against its remote, then push and
/// pull request actions. The next step in the ship lane is the primary one.
fn actions(
    ui: &mut Ui,
    git: &mut Git,
    status: &GitStatus,
    dock: &Dock<'_>,
    busy: bool,
    uncommitted: bool,
    commands: &mut Vec<ClientCommand>,
) {
    // The host knows about pull requests opened anywhere: by the agent, in
    // another thread, or in the browser. Without its answer, only the ones
    // this thread opened are known.
    let host_branch = status.host_branch.as_ref();
    let recorded = git::recorded_pull_request(dock.state).filter(|_| host_branch.is_none());
    let pull_request = host_branch.map_or_else(
        || recorded.map(|(pull_request, _)| pull_request.clone()),
        |host| host.open_pull_request.clone(),
    );
    let hosting = status.hosting.as_ref();
    let can_open = hosting.is_some_and(|host| host.capabilities.pull_requests);
    let ahead_of_base = status.base.as_ref().is_some_and(|base| base.ahead > 0);
    let unpushed = status.branch.is_some()
        && status.head.is_some()
        && (status.upstream.is_none() || status.ahead > 0);
    let composing = git.source == Source::Uncommitted && uncommitted;
    // One primary action at a time, the next step of the ship lane: commit
    // while composing, else open the pull request (it pushes first), else
    // push. Pushing leads only when it publishes something: commits the
    // upstream lacks, or a first push of a branch the base lacks.
    // The button stays visible when the host is known even if it cannot
    // open pull requests right now: the disabled state carries the reason,
    // such as the CLI the user still needs to install.
    // An open pull request takes every commit pushed to its branch, so it
    // needs no second one. When the host couldn't answer, a recorded pull
    // request may have been merged or closed since, and commits made after
    // it may need a new one: the action comes back beside the link, never
    // as the primary one, and the server returns the old one if it's open.
    let commits_since_pull_request =
        recorded.is_some_and(|(_, commit)| commit.is_none() || commit != status.head.as_deref());
    let offers_pull_request = (pull_request.is_none()
        || (commits_since_pull_request && ahead_of_base))
        && hosting.is_some()
        && !status.on_default_branch
        && status.branch.is_some();
    let pull_request_primary =
        !composing && offers_pull_request && ahead_of_base && pull_request.is_none();
    let push_worthwhile = status.ahead > 0 || (status.upstream.is_none() && ahead_of_base);
    let push_primary = !composing && unpushed && push_worthwhile && !pull_request_primary;
    // The right-to-left buttons do not narrow the row for the sync line,
    // so their width is measured by hand to keep the text off them.
    let mut actions_width = 0.0;
    let mut actions = 0;
    if let Some(pull_request) = &pull_request {
        actions_width += widgets::button_width(ui, None, &format!("#{}", pull_request.number));
        actions += 1;
    }
    if offers_pull_request {
        actions_width += widgets::button_width(ui, None, "Pull request");
        actions += 1;
    }
    if status.remote.is_some() && status.branch.is_some() {
        let label = if status.ahead > 0 && status.upstream.is_some() {
            format!("Push {}", status.ahead)
        } else {
            "Push".to_owned()
        };
        actions_width += widgets::button_width(ui, None, &label);
        actions += 1;
    }
    if actions > 0 {
        actions_width += 8.0 * actions as f32;
    }
    let (icon, line, color) = sync_line(status);
    let sync = |ui: &mut Ui, width: f32| {
        widgets::icon(ui, icon, widgets::ICON_INLINE, color);
        let (line_rect, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
        let mut line_ui = ui.new_child(UiBuilder::new().max_rect(line_rect));
        line_ui.add(
            Label::new(
                RichText::new(line.clone())
                    .font(theme::body(12.0))
                    .color(theme::text_muted()),
            )
            .truncate(),
        );
    };
    // Where the line would be squeezed to a few words, it takes its own
    // row above the buttons instead.
    let inline = widgets::ICON_INLINE + 8.0;
    let stacked = ui.available_width() - actions_width - inline - 6.0 < SYNC_LINE_MIN;
    if stacked {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            sync(ui, (ui.available_width() - inline).max(0.0));
        });
        ui.add_space(4.0);
    }
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.spacing_mut().item_spacing.x = 8.0;
        if !stacked {
            sync(ui, ui.available_width() - actions_width - inline - 6.0);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(pull_request) = &pull_request {
                let label = format!("#{}", pull_request.number);
                let response =
                    widgets::button(ui, ButtonKind::Secondary, None, &label).on_hover_text(
                        format!("Open pull request {} in the browser", pull_request.url),
                    );
                if response.clicked() {
                    ui.ctx()
                        .open_url(egui::OpenUrl::new_tab(pull_request.url.clone()));
                }
            }
            if offers_pull_request {
                let primary = pull_request_primary;
                let kind = if primary {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Secondary
                };
                let reason = if !can_open {
                    hosting
                        .and_then(|host| host.setup_hint.as_deref())
                        .or(Some("Pull requests aren’t available for this remote."))
                } else if !ahead_of_base {
                    Some("Commit first: the branch has nothing its base doesn’t.")
                } else {
                    None
                };
                let response = ui
                    .add_enabled_ui(!busy && reason.is_none(), |ui| {
                        widgets::button(ui, kind, None, "Pull request")
                    })
                    .inner;
                let host = hosting.map_or("the host", |host| host.name.as_str());
                let response = match (reason, &pull_request) {
                    (Some(reason), _) => response.on_disabled_hover_text(reason),
                    (None, Some(recorded)) => response.on_hover_text(format!(
                        "Open a pull request on {host} for the newer commits. If #{} is still \
                         open, it’s used instead.",
                        recorded.number
                    )),
                    (None, None) => {
                        response.on_hover_text(format!("Open a pull request on {host}"))
                    }
                };
                if response.clicked() {
                    git.open_pull_request(dock.thread_id, commands);
                }
            }
            if status.remote.is_some() && status.branch.is_some() {
                let kind = if push_primary {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Secondary
                };
                let label = if status.ahead > 0 && status.upstream.is_some() {
                    format!("Push {}", status.ahead)
                } else {
                    "Push".to_owned()
                };
                let reason = (!unpushed).then_some("Nothing to push: the remote has every commit.");
                let response = ui
                    .add_enabled_ui(!busy && unpushed, |ui| {
                        widgets::button(ui, kind, None, &label)
                    })
                    .inner;
                let response = match reason {
                    Some(reason) => response.on_disabled_hover_text(reason),
                    None => response.on_hover_text(match &status.remote {
                        Some(remote) => format!("Push to {}", remote.name),
                        None => "Push".to_owned(),
                    }),
                };
                if response.clicked() {
                    git.start(dock.thread_id, GitAction::Push, false, commands);
                }
            }
        });
    });
}

fn sync_line(status: &GitStatus) -> (Icon, String, Color32) {
    if let Some(operation) = &status.in_progress {
        return (
            Icon::Alert,
            format!("A {operation} is in progress. Finish it in a terminal."),
            theme::warning(),
        );
    }
    if status.conflicted_files > 0 {
        return (
            Icon::Alert,
            format!("{} with conflicts", plural(status.conflicted_files, "file")),
            theme::warning(),
        );
    }
    if status.branch.is_none() {
        return (Icon::Alert, "HEAD is detached".to_owned(), theme::warning());
    }
    if status.remote.is_none() {
        return (
            Icon::Branch,
            "No remote to push to".to_owned(),
            theme::text_faint(),
        );
    }
    // The header already names the branch, so an upstream of the same name
    // is named by its remote alone. One with another name is spelled out.
    let upstream =
        status
            .upstream
            .as_deref()
            .map(|upstream| match (&status.remote, &status.branch) {
                (Some(remote), Some(branch)) if upstream == format!("{}/{branch}", remote.name) => {
                    remote.name.as_str()
                }
                _ => upstream,
            });
    match upstream {
        None => (
            Icon::Branch,
            "Not on the remote yet".to_owned(),
            theme::text_faint(),
        ),
        Some(upstream) => match (status.ahead, status.behind) {
            (0, 0) => (
                Icon::Check,
                format!("Up to date with {upstream}"),
                theme::success(),
            ),
            (ahead, 0) => (
                Icon::ArrowUp,
                format!("{} to push", plural(ahead, "commit")),
                theme::text_faint(),
            ),
            (0, behind) => (
                Icon::Download,
                format!("{behind} behind {upstream}"),
                theme::warning(),
            ),
            (ahead, behind) => (
                Icon::Alert,
                format!("Diverged: {ahead} ahead, {behind} behind {upstream}"),
                theme::warning(),
            ),
        },
    }
}

#[derive(Clone, Copy)]
enum Tone {
    Live,
    Success,
    Danger,
}

struct NoticeOutput {
    dismissed: bool,
    clicked: Option<usize>,
}

/// One status card: what happened and what the user can do next.
fn notice(ui: &mut Ui, tone: Tone, title: &str, detail: &str, actions: &[&str]) -> NoticeOutput {
    let (fill, stroke, icon, color) = match tone {
        Tone::Live => (
            theme::accent_wash(),
            theme::accent().gamma_multiply(0.25),
            None,
            theme::accent(),
        ),
        Tone::Success => (
            theme::raised(),
            theme::border(),
            Some(Icon::Check),
            theme::success(),
        ),
        Tone::Danger => (
            theme::danger_wash(),
            theme::danger().gamma_multiply(0.3),
            Some(Icon::Alert),
            theme::danger(),
        ),
    };
    let mut output = NoticeOutput {
        dismissed: false,
        clicked: None,
    };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(theme::RADIUS)
        .inner_margin(Margin {
            left: 12,
            right: 6,
            top: 8,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (rect, _) = ui.allocate_exact_size(vec2(16.0, 20.0), Sense::hover());
                let glyph = Rect::from_center_size(rect.center(), vec2(15.0, 15.0));
                match icon {
                    Some(icon) => widgets::paint_icon(ui, glyph, icon, color),
                    None => {
                        let mut child = ui.new_child(UiBuilder::new().max_rect(glyph));
                        widgets::spinner(&mut child, 14.0, color);
                    }
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let width = ui.available_width() - 30.0;
                    ui.set_max_width(width.max(40.0));
                    ui.add(
                        Label::new(
                            RichText::new(title)
                                .font(theme::medium(13.0))
                                .color(theme::text_strong()),
                        )
                        .wrap(),
                    );
                    if !detail.is_empty() {
                        ui.add(
                            Label::new(
                                RichText::new(detail)
                                    .font(theme::body(12.0))
                                    .color(theme::text_muted()),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    }
                    if !actions.is_empty() {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (index, label) in actions.iter().enumerate() {
                                let kind = if index == 0 {
                                    ButtonKind::Secondary
                                } else {
                                    ButtonKind::Ghost
                                };
                                if widgets::button(ui, kind, None, label).clicked() {
                                    output.clicked = Some(index);
                                }
                            }
                        });
                    }
                });
                if !matches!(tone, Tone::Live) {
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if widgets::icon_button(ui, Icon::Cross, 22.0, "Dismiss").clicked() {
                            output.dismissed = true;
                        }
                    });
                }
            });
        });
    output
}

fn operation_notice(
    ui: &mut Ui,
    git: &mut Git,
    operation: &GitOperation,
    thread_id: &ThreadId,
    commands: &mut Vec<ClientCommand>,
) {
    let output = match operation.status {
        GitOperationStatus::Pending | GitOperationStatus::Running => {
            let title = match &operation.action {
                GitAction::Commit { .. } => "Committing…",
                GitAction::Push => "Pushing…",
                GitAction::CreatePullRequest { .. } => "Opening the pull request…",
            };
            let detail = match &operation.action {
                GitAction::Commit { message, .. } => {
                    message.lines().next().unwrap_or_default().to_owned()
                }
                GitAction::Push => "Sending the branch to its remote.".to_owned(),
                GitAction::CreatePullRequest { title, .. } => title.clone(),
            };
            notice(ui, Tone::Live, title, &detail, &[])
        }
        GitOperationStatus::Succeeded => {
            let outcome = operation.outcome.clone().unwrap_or_default();
            let short = outcome
                .commit
                .as_deref()
                .map(|sha| &sha[..sha.len().min(7)])
                .unwrap_or_default()
                .to_owned();
            let (title, detail, actions): (String, String, &[&str]) = match &operation.action {
                GitAction::Commit { message, .. } => (
                    format!("Committed {short}"),
                    message.lines().next().unwrap_or_default().to_owned(),
                    &[],
                ),
                GitAction::Push => (
                    "Pushed".to_owned(),
                    format!(
                        "{} is on {} at {short}.",
                        outcome.branch.as_deref().unwrap_or("The branch"),
                        outcome.remote.as_deref().unwrap_or("the remote")
                    ),
                    &[],
                ),
                GitAction::CreatePullRequest { title, .. } => match &outcome.pull_request {
                    // "Is open" is the host's to say. Without its answer it
                    // holds only for the commits it was opened with; past
                    // them the host may have merged or closed it.
                    Some(pull_request) => (
                        if still_open(
                            git.status.value.as_ref(),
                            outcome.commit.as_deref(),
                            pull_request,
                        ) {
                            format!("Pull request #{} is open", pull_request.number)
                        } else {
                            format!("Opened pull request #{}", pull_request.number)
                        },
                        title.clone(),
                        &["View pull request"],
                    ),
                    None => ("Pull request opened".to_owned(), title.clone(), &[]),
                },
            };
            let output = notice(ui, Tone::Success, &title, &detail, actions);
            if output.clicked == Some(0)
                && let Some(pull_request) = &outcome.pull_request
            {
                ui.ctx()
                    .open_url(egui::OpenUrl::new_tab(pull_request.url.clone()));
            }
            output
        }
        GitOperationStatus::Failed => {
            let failure = operation.failure.clone().unwrap_or_else(|| {
                meridian_core::git::GitFailure::new(GitFailureKind::Other, "Git failed.")
            });
            let title = failure_title(&operation.action, failure.kind);
            let mut actions: Vec<&str> = Vec::new();
            let confirm = failure.kind == GitFailureKind::ProtectedBranch;
            // The host refused what was sent, so sending it again unchanged
            // would fail the same way: the user gets their form back.
            let edit = matches!(operation.action, GitAction::CreatePullRequest { .. })
                && git::retryable(failure.kind)
                && !git::transient(failure.kind);
            if confirm {
                actions.push("Review and confirm");
            } else if edit {
                actions.push("Edit and try again");
            } else if git::retryable(failure.kind) {
                actions.push("Try again");
            }
            let output = notice(ui, Tone::Danger, title, &failure.message, &actions);
            if output.clicked == Some(0) {
                git.dismissed = Some(operation.id.clone());
                let action = operation.action.clone();
                if edit {
                    git.edit_pull_request(operation);
                } else if confirm {
                    git.confirm = Some(Confirm {
                        action,
                        branch: git
                            .status
                            .value
                            .as_ref()
                            .and_then(|status| status.branch.clone())
                            .unwrap_or_default(),
                    });
                } else {
                    git.start(thread_id, action, operation.allow_default_branch, commands);
                }
            }
            output
        }
    };
    if output.dismissed {
        git.dismissed = Some(operation.id.clone());
    }
}

fn failure_title(action: &GitAction, kind: GitFailureKind) -> &'static str {
    match kind {
        GitFailureKind::Diverged => "The remote branch moved ahead",
        GitFailureKind::AuthRequired => "Sign-in needed",
        GitFailureKind::ProtectedBranch => "Default branch needs confirmation",
        GitFailureKind::NothingToCommit => "Nothing to commit",
        GitFailureKind::BranchMismatch => "Checkout is on another branch",
        GitFailureKind::NoRemote => "No remote",
        GitFailureKind::Network => "Couldn’t reach the remote",
        GitFailureKind::NotPushed => "Branch isn’t pushed",
        GitFailureKind::HostUnsupported => "Host not supported",
        GitFailureKind::HostToolMissing => "GitHub CLI needed",
        GitFailureKind::CommitRejected => "Commit rejected",
        GitFailureKind::IdentityMissing => "Git doesn’t know who you are",
        GitFailureKind::TimedOut => "Git took too long",
        GitFailureKind::NotARepository => "Not a Git repository",
        GitFailureKind::PushRejected => "Push rejected",
        GitFailureKind::Other => match action {
            GitAction::Commit { .. } => "Commit failed",
            GitAction::Push => "Push failed",
            GitAction::CreatePullRequest { .. } => "Couldn’t open the pull request",
        },
    }
}

/// Asks before a commit or push lands on the default branch.
pub(super) fn confirm_dialog(
    ctx: &egui::Context,
    git: &mut Git,
    thread_id: &ThreadId,
    commands: &mut Vec<ClientCommand>,
) {
    let Some(confirm) = &git.confirm else {
        return;
    };
    let branch = if confirm.branch.is_empty() {
        "the default branch".to_owned()
    } else {
        confirm.branch.clone()
    };
    let (title, body, label) = match &confirm.action {
        GitAction::Commit { .. } => (
            format!("Commit to {branch}?"),
            format!(
                "This thread works in your project’s checkout, which is on {branch}, the \
                 repository’s default branch. The commit lands there directly instead of on a \
                 branch you can review."
            ),
            format!("Commit to {branch}"),
        ),
        _ => (
            format!("Push {branch}?"),
            format!(
                "This sends your commits straight to {branch}, the repository’s default branch, \
                 without a pull request."
            ),
            format!("Push {branch}"),
        ),
    };
    let mut choice = None;
    let modal = widgets::dialog("git-confirm-default-branch").show(ctx, |ui| {
        ui.set_width(400.0);
        ui.spacing_mut().item_spacing.y = 12.0;
        if widgets::dialog_header(ui, Icon::Alert, &title, "Close", true) {
            choice = Some(false);
        }
        ui.label(
            RichText::new(body)
                .font(theme::body(13.0))
                .color(theme::text_muted()),
        );
        ui.add_space(4.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if widgets::button(ui, ButtonKind::Primary, None, &label).clicked() {
                choice = Some(true);
            }
            if widgets::button(ui, ButtonKind::Secondary, None, "Cancel").clicked() {
                choice = Some(false);
            }
        });
    });
    if modal.should_close() && choice.is_none() {
        choice = Some(false);
    }
    match choice {
        Some(true) => {
            if let Some(confirm) = git.confirm.take() {
                git.start(thread_id, confirm.action, true, commands);
            }
        }
        Some(false) => git.confirm = None,
        None => {}
    }
}

/// The pull request form: title and description drafted by the agent,
/// both editable, then one button to open it.
pub(super) fn pull_request_dialog(
    ctx: &egui::Context,
    git: &mut Git,
    thread_id: &ThreadId,
    busy: bool,
    commands: &mut Vec<ClientCommand>,
) {
    let Some(status) = git.status.value.clone() else {
        return;
    };
    if git.pull_request.is_none() {
        return;
    }
    let mut close = false;
    let mut create = false;
    let mut redraft = false;
    let host = status
        .hosting
        .as_ref()
        .map_or("the host", |hosting| hosting.name.as_str())
        .to_owned();
    let supports_draft = status
        .hosting
        .as_ref()
        .is_some_and(|hosting| hosting.capabilities.draft_pull_requests);
    let modal = widgets::dialog("git-pull-request").show(ctx, |ui| {
        let Some(form) = git.pull_request.as_mut() else {
            return;
        };
        ui.set_width(520.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        if widgets::dialog_header(ui, Icon::PullRequest, "Open a pull request", "Close", true) {
            close = true;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            branch_chip(ui, status.branch.as_deref().unwrap_or("HEAD"), 190.0);
            ui.label(
                RichText::new("\u{2192}")
                    .font(theme::body(13.0))
                    .color(theme::text_faint()),
            );
            branch_chip(
                ui,
                status
                    .base
                    .as_ref()
                    .map_or("the default branch", |base| base.name.as_str()),
                140.0,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(base) = &status.base {
                    ui.label(
                        RichText::new(format!("{} on {host}", plural(base.ahead, "commit")))
                            .font(theme::body(12.0))
                            .color(theme::text_faint()),
                    );
                }
            });
        });
        if let Some(hint) = status
            .hosting
            .as_ref()
            .and_then(|host| host.setup_hint.as_deref())
        {
            notice(ui, Tone::Danger, "Setup needed", hint, &[]);
        }
        let drafting = form.drafting.running();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            field_label(ui, "Title");
            if form.kept {
                ui.label(
                    RichText::new("Kept from the attempt that failed")
                        .font(theme::body(11.5))
                        .color(theme::text_faint()),
                );
            }
        });
        let title_id = ui.make_persistent_id("git-pr-title");
        widgets::input_bar().show(ui, |ui| {
            let response = ui.add_enabled(
                !drafting,
                Field(
                    widgets::bar_text(
                        &mut Editable(&mut form.title),
                        if drafting {
                            "The agent is writing a title…"
                        } else {
                            "A short summary of the change"
                        },
                    )
                    .id(title_id)
                    .desired_width(f32::INFINITY),
                ),
            );
            if response.changed() {
                form.edited = true;
            }
            if std::mem::take(&mut form.focus) && !drafting {
                response.request_focus();
            }
        });
        field_label(ui, "Description");
        Frame::new()
            .fill(theme::code())
            .stroke(Stroke::new(1.0, theme::border()))
            .corner_radius(theme::RADIUS)
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("git-pr-body")
                    .max_height(220.0)
                    .show(ui, |ui| {
                        let response = ui.add_enabled(
                            !drafting,
                            Field(
                                TextEdit::multiline(&mut Editable(&mut form.body))
                                    .frame(Frame::NONE)
                                    .margin(Margin::ZERO)
                                    .font(theme::body(13.0))
                                    .text_color(theme::text_strong())
                                    .hint_text(
                                        RichText::new(if drafting {
                                            "The agent is reading the branch…"
                                        } else {
                                            "What changed and why. Markdown works."
                                        })
                                        .color(theme::text_faint()),
                                    )
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY),
                            ),
                        );
                        if response.changed() {
                            form.edited = true;
                        }
                    });
            });
        if let Draft::Failed(error) = &form.drafting {
            ui.label(
                RichText::new(format!("Couldn’t draft: {error}"))
                    .font(theme::body(12.0))
                    .color(theme::danger()),
            );
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let label = if drafting {
                "Drafting\u{2026}"
            } else {
                "Redraft"
            };
            if ui
                .add_enabled_ui(!drafting, |ui| small_button(ui, label))
                .inner
                .on_hover_text("Have the thread\u{2019}s agent write the title and description")
                .clicked()
            {
                redraft = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let ready = !form.title.trim().is_empty() && !drafting && !busy;
                let response = ui
                    .add_enabled_ui(ready, |ui| {
                        widgets::button(ui, ButtonKind::Primary, None, "Create pull request")
                    })
                    .inner;
                if response.clicked() {
                    create = true;
                }
                if widgets::button(ui, ButtonKind::Secondary, None, "Cancel").clicked() {
                    close = true;
                }
                if supports_draft {
                    ui.add_space(4.0);
                    let state = if form.draft { Check::On } else { Check::Off };
                    // Right-to-left: the label is added first so the tick
                    // lands on its left.
                    let label = ui.add(
                        Label::new(
                            RichText::new("Open as draft")
                                .font(theme::body(13.0))
                                .color(theme::text()),
                        )
                        .sense(Sense::click()),
                    );
                    let tick = checkbox(ui, state, "Open as a draft pull request");
                    if tick.clicked() || label.clicked() {
                        form.draft = !form.draft;
                    }
                }
            });
        });
    });
    if modal.should_close() {
        close = true;
    }
    if redraft {
        git.redraft_pull_request(thread_id, commands);
    }
    if create && let Some(form) = git.pull_request.take() {
        git.start(
            thread_id,
            GitAction::CreatePullRequest {
                title: form.title.trim().to_owned(),
                body: form.body.trim().to_owned(),
                draft: form.draft,
            },
            false,
            commands,
        );
    } else if close {
        git.pull_request = None;
    }
}

fn field_label(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::medium(12.0))
            .color(theme::text_muted()),
    );
}

fn branch_chip(ui: &mut Ui, name: &str, width: f32) {
    let galley = widgets::single_line(ui, name, theme::mono(11.5), theme::text(), width - 16.0);
    let (rect, response) =
        ui.allocate_exact_size(vec2(galley.size().x + 16.0, 24.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS_SM),
        theme::code(),
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        theme::text(),
    );
    response.on_hover_text(name);
}

/// The list header's subtitle: the branch and how it stands against its
/// upstream.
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

#[cfg(test)]
mod tests {
    use super::still_open;
    use meridian_core::git::PullRequestRef;
    use meridian_server::git::{GitStatus, HostBranch};

    fn pull_request(number: u64) -> PullRequestRef {
        PullRequestRef {
            number,
            url: format!("https://github.com/o/r/pull/{number}"),
        }
    }

    fn status(head: &str, host_branch: Option<HostBranch>) -> GitStatus {
        GitStatus {
            branch: Some("feature".to_owned()),
            head: Some(head.to_owned()),
            upstream: None,
            ahead: 0,
            behind: 0,
            base: None,
            on_default_branch: false,
            remote: None,
            changed_files: 0,
            conflicted_files: 0,
            in_progress: None,
            hosting: None,
            host_branch,
        }
    }

    #[test]
    fn a_pull_request_reads_as_open_only_while_the_host_says_so() {
        let opened = pull_request(42);
        let open_on_host = |number| {
            Some(HostBranch {
                open_pull_request: Some(pull_request(number)),
            })
        };
        // The host's answer wins over the commit it was opened at.
        let merged = status("a", Some(HostBranch::default()));
        assert!(!still_open(Some(&merged), Some("a"), &opened));
        let still = status("b", open_on_host(42));
        assert!(still_open(Some(&still), Some("a"), &opened));
        let replaced = status("a", open_on_host(43));
        assert!(!still_open(Some(&replaced), Some("a"), &opened));
        // Without it, only the commits it was opened with are known to be in it.
        assert!(still_open(Some(&status("a", None)), Some("a"), &opened));
        assert!(!still_open(Some(&status("b", None)), Some("a"), &opened));
        assert!(still_open(None, Some("a"), &opened));
    }
}
