use crate::widgets::{self, ButtonKind, Icon};
use crate::{pickers, theme};
use egui::{Align, Layout, RichText, Sense, Ui, vec2};
use meridian_core::domain::{RewindPhase, ThreadRewind, ThreadState};
use meridian_core::ids::RunId;

const BUTTON: f32 = 24.0;
const MENU: f32 = 264.0;
const ROW: f32 = 32.0;
const NOT_OFFERED: &str = "Files can’t be taken back from here";

type Choice = (&'static str, bool, fn(RunId) -> RewindAction);

pub enum RewindAction {
    Conversation(RunId),
    WithFiles(RunId),
    FilesOnly(RunId),
}

#[derive(Default)]
pub struct RewindControl {
    pub ready: bool,
    pub action: Option<RewindAction>,
}

impl RewindControl {
    pub fn new(ready: bool) -> Self {
        Self {
            ready,
            action: None,
        }
    }
}

pub(super) fn button(ui: &mut Ui, state: &ThreadState, run_id: &RunId, rewind: &mut RewindControl) {
    let button = ui
        .add_enabled_ui(rewind.ready, |ui| {
            widgets::icon_button(ui, Icon::Undo, BUTTON, "Rewind to here")
        })
        .inner;
    pickers::popover(&button).width(MENU).show(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let files = state.rewind_files_start(run_id).is_some();
        let choices: [Choice; 3] = [
            ("Rewind conversation", true, RewindAction::Conversation),
            (
                "Rewind conversation and files",
                files,
                RewindAction::WithFiles,
            ),
            ("Revert files only", files, RewindAction::FilesOnly),
        ];
        for (label, offered, action) in choices {
            let item = ui.add_enabled_ui(offered, |ui| {
                let color = if offered {
                    theme::text()
                } else {
                    theme::text_faint()
                };
                widgets::menu_item(ui, None, label, color)
            });
            let item = item.inner.on_disabled_hover_text(NOT_OFFERED);
            if item.clicked() {
                rewind.action = Some(action(run_id.clone()));
                ui.close();
            }
        }
    });
}

fn left_behind(state: &ThreadState, rewind: &ThreadRewind) -> Option<String> {
    let files = rewind.files.as_ref()?;
    let revert = state
        .every_checkpoint()
        .find(|checkpoint| checkpoint.id == *files)?
        .revert
        .as_ref()?;
    if let Some(error) = &revert.error {
        return Some(format!("Couldn’t bring the files back. {error}"));
    }
    match revert.kept.len() {
        0 => None,
        1 => Some("1 file was left as it is.".to_owned()),
        count => Some(format!("{count} files were left as they are.")),
    }
}

pub(crate) fn banner(ui: &mut Ui, state: &ThreadState, ready: bool) -> bool {
    let Some(rewind) = state.thread.as_ref().and_then(|t| t.rewind.as_ref()) else {
        return false;
    };
    let text = match rewind.phase {
        RewindPhase::RevertingFiles => "Putting files back before rewinding…".to_owned(),
        RewindPhase::RestoringFiles => "Bringing files back…".to_owned(),
        RewindPhase::Rewound => {
            let turns = state
                .rewound
                .runs
                .iter()
                .filter(|run| run.rewound_by() == Some(rewind.id.as_str()))
                .filter(|run| run.steered_into().is_none() && run.started_at.is_some())
                .count();
            let past = match turns {
                0 => "Rewound.".to_owned(),
                1 => "Rewound past 1 turn.".to_owned(),
                turns => format!("Rewound past {turns} turns."),
            };
            match left_behind(state, rewind) {
                Some(left) => format!("{past} {left} Send a message to keep it this way."),
                None => format!("{past} Send a message to keep it this way."),
            }
        }
    };
    let waiting = rewind.phase != RewindPhase::Rewound;
    let mut undo = false;
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), ROW),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if !waiting {
                undo = ui
                    .add_enabled_ui(ready, |ui| {
                        widgets::button(ui, ButtonKind::Secondary, None, "Undo rewind")
                    })
                    .inner
                    .clicked();
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let (slot, _) =
                    ui.allocate_exact_size(vec2(widgets::ICON_INLINE, ROW), Sense::hover());
                let glyph = egui::Rect::from_center_size(
                    slot.center(),
                    egui::Vec2::splat(widgets::ICON_INLINE),
                );
                widgets::paint_icon(ui, glyph, Icon::Undo, theme::text_faint());
                let label = RichText::new(text.as_str())
                    .font(theme::body(12.5))
                    .color(theme::text_muted());
                ui.add(egui::Label::new(label).truncate())
                    .on_hover_text(text.as_str());
            });
        },
    );
    undo
}
