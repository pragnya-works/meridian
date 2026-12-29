use super::file_list::{Check, ListAction, checkbox, plural};
use crate::file_inspector::changes::Tally;
use crate::file_inspector::git::{Diff, Git, Source};
use crate::file_inspector::view::{TABS, band, changes_label, quiet};
use crate::pickers::{self, Choice};
use crate::theme;
use egui::{Align, Label, Layout, Ui};

const MENU_WIDTH: f32 = 300.0;

struct Scope {
    source: Source,
    name: &'static str,
    files: usize,
    detail: String,
}

pub(crate) fn scope_bar(ui: &mut Ui, git: &mut Git, turns: usize) -> Option<ListAction> {
    let repository = git.status.value.is_some() || git.status.loading();
    if !repository {
        git.source = Source::Turns;
    }
    let scopes = scopes(git, turns, repository);
    let shown = git.source;
    let name = scopes
        .iter()
        .find(|scope| scope.source == shown)
        .map_or("Agent work", |scope| scope.name);
    let mut action = None;
    let mut picked = None;
    band(ui, TABS, theme::bg(), true, |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if shown == Source::Uncommitted
            && let Some(state) = included(git)
            && checkbox(ui, state, "Include every file").clicked()
        {
            action = Some(ListAction::ToggleAll);
        }
        let trigger = pickers::plain_trigger(ui, "Changes shown", name);
        pickers::popover(&trigger).width(MENU_WIDTH).show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for scope in &scopes {
                let title = match scope.files {
                    0 => scope.name.to_owned(),
                    files => format!("{} · {}", scope.name, files_label(files)),
                };
                let choice = Choice {
                    detail: Some(&scope.detail),
                    ..Choice::new(scope.source == shown, &title)
                };
                if pickers::choice(ui, choice) {
                    picked = Some(scope.source);
                }
            }
        });
        summary(ui, git, turns);
    });
    if let Some(source) = picked {
        git.source = source;
        ui.ctx().request_repaint();
    }
    action
}

fn scopes(git: &Git, turns: usize, repository: bool) -> Vec<Scope> {
    let mut scopes = vec![Scope {
        source: Source::Turns,
        name: "Agent work",
        files: turns,
        detail: "Changed while the agent was working".to_owned(),
    }];
    if repository {
        let base = git.status.value.as_ref().and_then(|s| s.base.as_ref());
        let base = base.map_or("the base branch", |base| base.name.as_str());
        scopes.push(Scope {
            source: Source::Uncommitted,
            name: "Not committed",
            files: diff(git, Source::Uncommitted).map_or(0, |diff| diff.files.len()),
            detail: "Changed, but not saved in Git yet".to_owned(),
        });
        scopes.push(Scope {
            source: Source::Branch,
            name: "Committed",
            files: diff(git, Source::Branch).map_or(0, |diff| diff.files.len()),
            detail: format!("Saved in Git, but not in {base} yet"),
        });
    }
    scopes
}

fn diff(git: &Git, source: Source) -> Option<&Diff> {
    if git.status.error.is_some() {
        return None;
    }
    match source {
        Source::Turns => None,
        Source::Uncommitted => git.uncommitted.value.as_ref(),
        Source::Branch => git.branch.value.as_ref(),
    }
}

fn included(git: &Git) -> Option<Check> {
    let all = diff(git, Source::Uncommitted)?.files.len();
    let included = git.included().len();
    (all > 0).then_some(match included {
        0 => Check::Off,
        n if n == all => Check::On,
        _ => Check::Mixed,
    })
}

fn summary(ui: &mut Ui, git: &Git, turns: usize) {
    let diff = diff(git, git.source);
    let files = match git.source {
        Source::Turns => turns,
        _ => diff.map_or(0, |diff| diff.files.len()),
    };
    if files == 0 {
        return;
    }
    let chosen = git.included().len();
    let mut summary = if git.source == Source::Uncommitted && chosen != files {
        format!("{chosen} of {files} files")
    } else {
        files_label(files)
    };
    if diff.is_some_and(|diff| diff.truncated) {
        summary.push_str(" · patch cut at 2 MiB");
    }
    let tally = diff.map(|diff| {
        diff.files
            .iter()
            .fold(Tally::default(), |total, file| Tally {
                added: total.added + file.added as usize,
                removed: total.removed + file.removed as usize,
            })
    });
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if let Some(tally) = tally {
            ui.add(Label::new(changes_label(tally)));
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add(Label::new(quiet(summary)).truncate());
        });
    });
}

fn files_label(count: usize) -> String {
    plural(count as u32, "file")
}
