use meridian_core::revert::{KeptReason, RevertPreview, RevertWarning};

pub(crate) fn reason(reason: &KeptReason) -> &str {
    match reason {
        KeptReason::ContentNotRecorded => "Contents not recorded",
        KeptReason::NotRecorded => "No earlier version",
        KeptReason::ChangedSince => "Changed since",
        KeptReason::HistoryChanged => "Branch history changed",
        KeptReason::PresentBefore => "Was here before the turn",
        KeptReason::Failed { message } => message,
    }
}

pub(super) fn summary(preview: &RevertPreview) -> String {
    if preview.files.is_empty() {
        return if preview.kept.is_empty() {
            "The files are already as they were before this turn.".to_owned()
        } else {
            "None of these files can be put back.".to_owned()
        };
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
        1 => {
            warnings.push("The changes of 1 turn were not recorded. What it did stays.".to_owned())
        }
        count => warnings.push(format!(
            "The changes of {count} turns were not recorded. What they did stays."
        )),
    }
    let history_changed = preview
        .kept
        .iter()
        .any(|file| file.reason == KeptReason::HistoryChanged);
    if history_changed {
        warnings.push(
            "The branch was switched, merged, rebased or reset, so those files are left alone."
                .to_owned(),
        );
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
