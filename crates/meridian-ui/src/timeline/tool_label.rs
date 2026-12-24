//! A single-line description of a tool, separate from the complete command.

use super::first_baseline;
use crate::{
    theme,
    widgets::{self, Icon},
};
use egui::{Rect, Ui, pos2};
use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};

/// Some execution tools describe a file read instead of naming a command.
/// Only abbreviate a plain path. Keep shell arguments and expressions intact.
fn read_title(title: &str) -> Option<(&str, Option<&str>)> {
    let target = title
        .strip_prefix("Read ")
        .or_else(|| title.strip_prefix("Reading "))?;
    let (path, lines) = if let Some(rest) = target.strip_prefix("lines ") {
        let (range, path) = rest.split_once(" in ")?;
        let (start, end) = range.split_once('-')?;
        start.parse::<u64>().ok()?;
        end.parse::<u64>().ok()?;
        (path, Some(range))
    } else {
        (target, None)
    };
    (!path.is_empty()
        && !path.contains(char::is_whitespace)
        && !path.contains([';', '|', '&', '$', '\'', '"', '`', '<', '>'])
        && !path.contains("://"))
    .then_some((path, lines))
}

/// The part of a command worth a single line: its first line, without the
/// folder change in front. The details keep the command whole.
fn command_line(command: &str) -> &str {
    let line = command
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(command);
    line.strip_prefix("cd ")
        .and_then(|rest| rest.split_once(" && "))
        .map(|(_, rest)| rest.trim_start())
        .filter(|rest| !rest.is_empty())
        .unwrap_or(line)
}

/// What a settled tool call did, for summaries of several calls.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Deed {
    Read,
    Search,
    Run,
    Fetch,
    /// Ran a sub-agent.
    Delegate,
    Other,
}

/// Classifies a tool call and names its target, so repeats can be counted
/// once.
pub(super) fn deed<'a>(kind: &str, title: &'a str) -> (Deed, &'a str) {
    if matches!(kind, "read" | "execute")
        && let Some((path, _)) = read_title(title)
    {
        return (Deed::Read, path);
    }
    let first = title.split_whitespace().next().unwrap_or_default();
    let deed = match kind {
        "read" => Deed::Read,
        "search" => Deed::Search,
        "fetch" => Deed::Fetch,
        "execute" if matches!(first, "Search" | "Searched" | "Find") => Deed::Search,
        "execute" => Deed::Run,
        _ => Deed::Other,
    };
    (deed, title)
}

struct ToolSummary<'a> {
    verb: Option<&'static str>,
    target: &'a str,
    lines: Option<&'a str>,
    file: bool,
    mono: bool,
}

/// Whether a title already reads as an action, such as "Search for tests".
fn is_phrased(title: &str) -> bool {
    let first = title
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    matches!(
        first.as_str(),
        "read"
            | "reading"
            | "edit"
            | "editing"
            | "write"
            | "writing"
            | "search"
            | "searching"
            | "grep"
            | "find"
            | "fetch"
            | "fetching"
            | "delete"
            | "move"
            | "list"
            | "view"
            | "open"
            | "create"
            | "update"
            | "apply"
            | "glob"
    )
}

/// The finished and the running verb for a kind of tool.
fn verbs(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "execute" => ("Ran", "Running"),
        "read" => ("Read", "Reading"),
        "edit" => ("Edited", "Editing"),
        "delete" => ("Deleted", "Deleting"),
        "move" => ("Moved", "Moving"),
        "search" => ("Searched", "Searching"),
        "fetch" => ("Fetched", "Fetching"),
        _ => return None,
    })
}

/// Phrases a tool call as a verb and its target: "Ran cargo test".
fn tool_summary<'a>(item: &TurnItem, kind: &str, title: &'a str) -> ToolSummary<'a> {
    let live = matches!(item.status, TurnItemStatus::Streaming);
    let tense = |(done, running)| if live { running } else { done };
    if matches!(kind, "read" | "execute")
        && let Some((path, lines)) = read_title(title)
    {
        return ToolSummary {
            verb: verbs("read").map(tense),
            target: path,
            lines,
            file: true,
            mono: true,
        };
    }
    let pathlike = !title.contains(char::is_whitespace) && title.contains(['.', '/']);
    let phrased = is_phrased(title);
    // Preserve descriptions such as “Read Project notes.md” verbatim.
    // Lowercase commands such as “read -r input” still get a verb.
    let verbatim = phrased && (kind != "execute" || title.starts_with(char::is_uppercase));
    let verb = verbs(kind).filter(|_| !verbatim).map(tense);
    ToolSummary {
        verb,
        target: if kind == "execute" {
            command_line(title)
        } else {
            title
        },
        lines: None,
        file: kind == "read" && pathlike,
        mono: kind == "execute" || item.kind == TurnItemKind::CommandOutput || pathlike,
    }
}

fn tool_icon(kind: &str) -> Icon {
    match kind {
        "execute" => Icon::Terminal,
        "edit" | "delete" | "move" => Icon::Pencil,
        "read" => Icon::File,
        "search" => Icon::Search,
        "fetch" => Icon::Globe,
        _ => Icon::Wrench,
    }
}

/// Returns whether the full command should also appear in the details.
pub(super) fn paint(
    ui: &Ui,
    rect: Rect,
    node: Rect,
    item: &TurnItem,
    kind: &str,
    title: &str,
    open: Option<bool>,
) -> bool {
    let summary = tool_summary(item, kind, title);
    let icon = if summary.file {
        Icon::File
    } else {
        tool_icon(kind)
    };
    match item.status {
        TurnItemStatus::Streaming => widgets::paint_spinner(ui, node.shrink(0.5), theme::accent()),
        TurnItemStatus::Failed => widgets::paint_icon(ui, node, icon, theme::danger()),
        _ => widgets::paint_icon(ui, node, icon, theme::text_faint()),
    }
    let mut x = rect.left() + super::RAIL_TEXT;
    let right = rect.right() - if open.is_some() { 20.0 } else { 0.0 };
    let painter = ui.painter().with_clip_rect(rect);
    // A mono target sits on the verb's baseline, not centered in its own box.
    let mut baseline = None;
    if let Some(verb) = summary.verb {
        let galley = widgets::single_line(
            ui,
            verb,
            theme::medium(13.0),
            theme::text_muted(),
            (right - x).max(0.0),
        );
        let width = galley.size().x;
        let top = rect.center().y - galley.size().y / 2.0;
        baseline = Some(top + first_baseline(&galley));
        painter.galley(pos2(x, top), galley, theme::text_muted());
        x += width + 6.0;
    }
    let font = if summary.mono {
        theme::mono(12.5)
    } else {
        theme::body(13.0)
    };
    let width = (right - x).max(0.0);
    let target = if summary.file {
        let glyph = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0'));
        let count = ((width / glyph).floor() as usize).min(40);
        let suffix = summary
            .lines
            .map_or_else(String::new, |range| format!(":{range}"));
        let path = widgets::compact_path(summary.target, count.saturating_sub(suffix.len()));
        std::borrow::Cow::Owned(format!("{path}{suffix}"))
    } else {
        std::borrow::Cow::Borrowed(summary.target)
    };
    let galley = widgets::single_line(ui, &target, font, theme::text_muted(), width);
    let top = baseline.map_or(rect.center().y - galley.size().y / 2.0, |baseline| {
        baseline - first_baseline(&galley)
    });
    let elided = galley.elided || target != title;
    if let Some(open) = open {
        super::rail_caret(ui, open, (x + galley.size().x).min(right), rect.center().y);
    }
    painter.galley(pos2(x, top), galley, theme::text_muted());
    elided
}
