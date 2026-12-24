use super::diff_view::{MAX_DIFF_LINES, code_block, diff_view};
use super::rail::{rail_details, rail_hover, rail_row, row_content};
use super::{TimelineContext, tool_label};
use crate::diff::{file_diffs, has_file_diffs};
use crate::file_inspector::{FileSelection, tool_paths};
use crate::{theme, widgets};
use egui::{Align, Id, Layout, Rect, RichText, Sense, Ui};
use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
use serde_json::Value;

pub(super) fn tool_call(ui: &mut Ui, item: &TurnItem, cx: &mut TimelineContext<'_>) -> Rect {
    let id = item.id.to_string();
    let payload = item.payload.as_ref().unwrap_or(&Value::Null);
    let kind = payload["kind"].as_str().unwrap_or("other");
    let title = tool_title(item, kind);
    let output = item.text.as_deref().filter(|text| !text.trim().is_empty());
    let command = (kind == "execute" && !title.is_empty()).then_some(title.as_str());
    let has_diffs = has_file_diffs(payload);
    let can_expand = command.is_some() || output.is_some() || has_diffs;
    let open = can_expand && cx.is_open(&id, false);
    let category = match (kind, &item.kind) {
        ("execute", _) => "Command",
        ("edit" | "delete" | "move", _) => "File changes",
        ("read", _) => "Read files",
        ("search", _) => "Search",
        ("fetch", _) => "Fetch",
        (_, TurnItemKind::CommandOutput) => "Command output",
        _ => "Tool call",
    };
    let status = match item.status {
        TurnItemStatus::Pending => Some(("Queued", theme::text_faint())),
        TurnItemStatus::Failed => Some(("Failed", theme::danger())),
        TurnItemStatus::Cancelled => Some(("Skipped", theme::text_faint())),
        TurnItemStatus::Streaming | TurnItemStatus::Completed => None,
    };

    let read_target = (kind == "read")
        .then(|| tool_paths(payload))
        .and_then(|mut paths| if paths.len() == 1 { paths.pop() } else { None });
    let clickable = can_expand || read_target.is_some();
    let (rect, node, response) = rail_row(
        ui,
        if clickable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if can_expand {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("{category}: {title}"),
            )
        });
    } else if let Some((path, _)) = &read_target {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                ui.is_enabled(),
                format!("View file: {path}"),
            )
        });
    }
    rail_hover(ui, rect, &response, clickable);
    let disclosure = (can_expand && read_target.is_none()).then_some(open);
    if let Some(expanded) = disclosure {
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_expanded(expanded));
    }
    let meta = row_content(ui, rect, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if let Some((label, color)) = status {
            ui.label(RichText::new(label).font(theme::medium(12.0)).color(color));
        }
        if let Some(millis) = payload["durationMs"].as_i64() {
            ui.label(
                RichText::new(widgets::duration_label(millis))
                    .font(theme::mono(11.5))
                    .color(theme::text_faint()),
            );
        }
    });
    let mut label = rect;
    label.set_right(meta.left() - 8.0);
    let elided = tool_label::paint(ui, label, node, item, kind, &title, disclosure);
    let response = response.on_hover_text(&title);
    if response.clicked() {
        if let Some((path, line)) = read_target {
            *cx.file_selection = Some(FileSelection::file(&path, line));
        } else if can_expand {
            cx.toggle(&id);
        }
    }
    if open {
        let exit_code = payload["exitCode"].as_i64();
        let cwd = payload["cwd"].as_str();
        let has_meta = kind == "execute" && (exit_code.is_some() || cwd.is_some());
        let command = command.filter(|_| elided || !(has_meta || has_diffs || output.is_some()));
        rail_details(ui, |ui| {
            ui.spacing_mut().interact_size.y = 0.0;
            ui.spacing_mut().item_spacing.y = 8.0;
            if has_meta {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    if let Some(code) = exit_code {
                        ui.label(
                            RichText::new(format!("Exit code {code}"))
                                .font(theme::mono(11.5))
                                .color(if code == 0 {
                                    theme::text_faint()
                                } else {
                                    theme::danger()
                                }),
                        );
                    }
                    if let Some(cwd) = cwd {
                        widgets::truncated(
                            ui,
                            RichText::new(cwd)
                                .font(theme::mono(11.5))
                                .color(theme::text_faint()),
                        )
                        .on_hover_text(cwd);
                    }
                });
            }
            if let Some(command) = command {
                code_block(ui, &format!("{id}:command"), None, command, 100.0, false);
            }
            if has_diffs {
                for (index, diff) in file_diffs(payload).iter().enumerate() {
                    let key = Id::unique((&id, "diff", index));
                    diff_view(ui, key, diff, MAX_DIFF_LINES, Some(&id), cx.file_selection);
                }
            }
            if let Some(output) = output {
                code_block(
                    ui,
                    &id,
                    Some("Output"),
                    output,
                    220.0,
                    item.status == TurnItemStatus::Streaming,
                );
            }
        });
    }
    node
}

pub(super) fn tool_title(item: &TurnItem, kind: &str) -> String {
    let title = item.title.as_deref().unwrap_or("Tool call");
    if kind != "execute" {
        return title.to_owned();
    }
    let shown = display_command(title);
    let Some(programs) = ["Ran ", "Running "]
        .iter()
        .find_map(|verb| shown.strip_prefix(verb))
    else {
        return shown;
    };
    item.payload
        .as_ref()
        .and_then(|payload| payload.pointer("/rawInput/command"))
        .and_then(Value::as_str)
        .filter(|command| !command.trim().is_empty())
        .map_or_else(|| programs.trim_start().to_owned(), display_command)
}

pub(super) fn first_baseline(galley: &egui::Galley) -> f32 {
    galley
        .rows
        .first()
        .and_then(|row| Some(row.pos.y + row.row.glyphs.first()?.pos.y))
        .unwrap_or(galley.size().y / 2.0)
}

pub fn display_command(command: &str) -> String {
    let trimmed = command.trim();
    let trimmed = trimmed
        .strip_prefix("Run `")
        .and_then(|rest| rest.strip_suffix('`'))
        .unwrap_or(trimmed);
    for flag in [" -lc ", " -c "] {
        if let Some((shell, inner)) = trimmed.split_once(flag) {
            let program = shell.rsplit('/').next().unwrap_or(shell);
            if matches!(program, "sh" | "bash" | "zsh" | "fish") {
                let inner = inner.trim();
                let unquoted = inner
                    .strip_prefix('\'')
                    .and_then(|rest| rest.strip_suffix('\''))
                    .or_else(|| {
                        inner
                            .strip_prefix('"')
                            .and_then(|rest| rest.strip_suffix('"'))
                    })
                    .unwrap_or(inner);
                return unquoted.to_owned();
            }
        }
    }
    trimmed.to_owned()
}
