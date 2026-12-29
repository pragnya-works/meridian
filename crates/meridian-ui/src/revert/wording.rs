use meridian_core::revert::{KeptReason, RevertPreview, RevertWarning};

pub(crate) fn reason(reason: &KeptReason) -> &str {
    match reason {
        KeptReason::ContentNotRecorded => "Contents not recorded",
        KeptReason::NotRecorded => "No earlier version",
        KeptReason::ChangedSince => "Changed since",
        KeptReason::HistoryChanged => "Git state changed",
        KeptReason::PresentBefore => "Was here before the turn",
        KeptReason::Failed { message } => message,
    }
}

pub(super) fn title(rewinding: bool) -> &'static str {
    if rewinding {
        "Rewind conversation and files?"
    } else {
        "Revert file changes?"
    }
}

pub(super) fn confirmation(rewinding: bool, files: Option<usize>, pending: bool) -> String {
    let Some(files) = files else {
        return if rewinding { "Rewind" } else { "Revert" }.to_owned();
    };
    match (rewinding, pending, files) {
        (true, true, _) => "Rewinding…".to_owned(),
        (true, false, 0) => "Rewind conversation only".to_owned(),
        (true, false, 1) => "Rewind and revert 1 file".to_owned(),
        (true, false, count) => format!("Rewind and revert {count} files"),
        (false, true, _) => "Reverting…".to_owned(),
        (false, false, 1) => "Revert 1 file".to_owned(),
        (false, false, count) => format!("Revert {count} files"),
    }
}

pub(super) fn lost_connection(rewinding: bool) -> &'static str {
    if rewinding {
        "Connection lost before the rewind was confirmed. The thread shows whether it happened."
    } else {
        "Connection lost before the revert was confirmed. The turn’s card shows whether it happened."
    }
}

pub(super) fn summary(preview: &RevertPreview, rewinding: bool) -> String {
    if preview.files.is_empty() {
        let nothing = if preview.unrecorded_turns > 0 && preview.kept.is_empty() {
            "There are no recorded changes to put back."
        } else if preview.kept.is_empty() {
            "The files are already as they were before this turn."
        } else {
            "None of these files can be put back."
        };
        return if rewinding {
            format!("{nothing} You can still rewind the conversation.")
        } else {
            nothing.to_owned()
        };
    }
    if rewinding {
        return "The chat goes back to before this message, and these files with it. You can \
                undo until you send another message."
            .to_owned();
    }
    let scope = match preview.turns {
        0 | 1 => "Takes back this turn.".to_owned(),
        2 => "Takes back this turn and the next.".to_owned(),
        turns => format!("Takes back this turn and the {} after it.", turns - 1),
    };
    format!("{scope} The chat stays, and you can undo this.")
}

pub(super) fn warnings(preview: &RevertPreview) -> Vec<String> {
    let edited = preview.files.iter().filter(|file| file.edited).count();
    let mut warnings = Vec::new();
    match edited {
        0 => {}
        1 => warnings.push("1 file was also edited outside these turns. That goes too.".to_owned()),
        count => warnings.push(format!(
            "{count} files were also edited outside these turns. That goes too."
        )),
    }
    match preview.unrecorded_turns {
        0 => {}
        1 => warnings
            .push("The changes from 1 turn were not recorded. What it did stays.".to_owned()),
        count => warnings.push(format!(
            "The changes from {count} turns were not recorded. What they did stays."
        )),
    }
    let history_changed = preview
        .kept
        .iter()
        .any(|file| file.reason == KeptReason::HistoryChanged);
    if history_changed {
        warnings
            .push("Git state changed, so Meridian will leave the affected files alone.".to_owned());
    }
    warnings.extend(
        preview
            .warnings
            .iter()
            .map(|warning| caution(*warning).to_owned()),
    );
    warnings
}

fn caution(warning: RevertWarning) -> &'static str {
    match warning {
        RevertWarning::CommitsStay => "Commits made since this turn started stay in your branch.",
        RevertWarning::Unchecked => {
            "Some of this was recorded before Meridian tracked branches. Check the list."
        }
        RevertWarning::SharedFolder => {
            "Another thread worked in this folder then. Its changes may be listed."
        }
        RevertWarning::Interrupted => {
            "Meridian closed during a turn. Changes made until it reopened may be listed."
        }
    }
}
