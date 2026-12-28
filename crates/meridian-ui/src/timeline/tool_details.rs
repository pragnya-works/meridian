use super::TimelineContext;
use super::diff_view::{Heading, MAX_DIFF_LINES, diff_view};
use super::rail::rail_details;
use super::sheet::{Keep, text_sheet};
use super::tool_label::{Deed, deed};
use super::tool_output::{self, COMMAND_LINES, Output};
use crate::diff::{FileDiff, file_diffs};
use egui::{Id, Ui};
use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
use serde_json::Value;

const APART: f32 = 8.0;

#[derive(Clone, Copy)]
pub(super) enum Action<'a> {
    Copy(&'a str, &'static str),
    Diff(&'a str),
}

pub(super) struct Details<'a> {
    id: &'a str,
    diffs: Vec<FileDiff>,
    output: Option<Output<'a>>,
}

impl<'a> Details<'a> {
    pub(super) fn new(
        id: &'a str,
        item: &'a TurnItem,
        payload: &'a Value,
        kind: &'a str,
        output: Option<&'a str>,
    ) -> Self {
        let title = item.title.as_deref().unwrap_or_default();
        let searches = deed(kind, title).0 == Deed::Search;
        let logs = item.status == TurnItemStatus::Streaming
            || (!searches && (kind == "execute" || item.kind == TurnItemKind::CommandOutput));
        let kind = if searches { "search" } else { kind };
        Self {
            id,
            diffs: file_diffs(payload),
            output: output.map(|text| Output {
                id,
                text,
                kind,
                query: ["/rawInput/pattern", "/rawInput/query"]
                    .iter()
                    .find_map(|field| payload.pointer(field)?.as_str()),
                keep: if logs { Keep::End } else { Keep::Start },
            }),
        }
    }

    pub(super) fn titled(&self, title: &str) -> Option<&FileDiff> {
        let [diff] = self.diffs.as_slice() else {
            return None;
        };
        let name = diff.path.rsplit('/').next().unwrap_or(&diff.path);
        title.contains(name).then_some(diff)
    }

    pub(super) fn action<'b>(
        &'b self,
        titled: Option<&'b FileDiff>,
        command: Option<&'b str>,
    ) -> Option<Action<'b>> {
        titled
            .map(|diff| Action::Diff(&diff.path))
            .or_else(|| {
                let output = self.output.as_ref()?;
                Some(Action::Copy(output.text, "Copy output"))
            })
            .or_else(|| command.map(|command| Action::Copy(command, "Copy command")))
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        command: Option<&str>,
        named: bool,
        cx: &mut TimelineContext<'_>,
    ) {
        rail_details(ui, |ui| {
            ui.spacing_mut().interact_size.y = 0.0;
            ui.spacing_mut().item_spacing.y = APART;
            for (index, diff) in self.diffs.iter().enumerate() {
                let key = Id::unique((self.id, "diff", index));
                let heading = if named {
                    Heading::Opens(self.id)
                } else {
                    Heading::Hidden
                };
                diff_view(ui, key, diff, MAX_DIFF_LINES, heading, cx.file_selection);
            }
            if command.is_none() && self.output.is_none() {
                return;
            }
            text_sheet(ui, |ui, fill| {
                if let Some(command) = command {
                    tool_output::command(ui, self.id, command, COMMAND_LINES, fill, cx);
                    if self.output.is_some() {
                        ui.add_space(APART);
                    }
                }
                if let Some(output) = &self.output {
                    output.show(ui, fill, cx);
                }
            });
        });
    }
}
