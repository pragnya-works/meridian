use super::forks::Stage;
use super::steps;
use super::support::now;
use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    Checkpoint, CheckpointFile, CheckpointStatus, ForkOrigin, Run, ThreadState,
};
use meridian_core::ids::{CheckpointId, ThreadId};
use meridian_core::revert::{FileRevert, RevertStatus};

fn inherit(state: &mut ThreadState) {
    state.thread.as_mut().unwrap().forked_from = Some(ForkOrigin {
        thread_id: ThreadId::new(),
        run_id: None,
        title: "Source".into(),
        own_worktree: false,
    });
    for run in &mut state.runs {
        run.metadata.insert(Run::INHERITED.into(), true.into());
    }
}

fn changed_files(state: &mut ThreadState, turn: usize, revert: Option<RevertStatus>) {
    let run = &state.runs[turn];
    state.checkpoints.push(Checkpoint {
        id: CheckpointId::new(),
        thread_id: run.thread_id.clone(),
        run_id: run.id.clone(),
        ordinal: turn as u32 + 1,
        status: CheckpointStatus::Completed,
        commit_id: None,
        parent_commit_id: None,
        files: vec![CheckpointFile {
            path: "a.rs".into(),
            added_lines: 1,
            removed_lines: 0,
        }],
        diff: None,
        error: None,
        folders: vec![],
        repositories: vec![],
        workspace: None,
        revert: revert.map(|status| FileRevert {
            status,
            plan: "plan".into(),
            repositories: vec![],
            files: vec!["a.rs".into()],
            kept: vec![],
            error: None,
            requested_at: now(),
            updated_at: now(),
        }),
        created_at: now(),
    });
}

#[test]
fn a_branch_cannot_undo_a_revert_made_in_the_original() {
    for inherited in [false, true] {
        let stage = Stage::with(|shell, _| {
            let state = shell.model.thread.as_mut().unwrap();
            if inherited {
                inherit(state);
            }
            changed_files(state, 0, Some(RevertStatus::Reverted));
        });
        stage.window.get_by_label("Reverted");
        let undo = stage.window.query_by_role_and_label(Role::Button, "Undo");
        assert_eq!(undo.is_none(), inherited);
    }
}

#[test]
fn every_reverted_turn_of_a_branch_says_where_that_happened() {
    let together = "Taken back together with an earlier turn";
    for (inherited, expected) in [
        (true, &format!("{together}, in the original thread")[..]),
        (false, together),
    ] {
        let mut stage = Stage::with(|shell, _| {
            let state = shell.model.thread.as_mut().unwrap();
            if inherited {
                inherit(state);
            }
            changed_files(state, 0, Some(RevertStatus::Reverted));
            changed_files(state, 1, None);
        });
        let reverted = stage.window.query_all_by_label("Reverted");
        reverted.last().unwrap().hover();
        for _ in 0..3 {
            stage.window.run();
        }
        stage.window.get_by_label(expected);
    }
}

#[test]
fn nothing_branches_while_files_are_being_reverted() {
    for status in [RevertStatus::Reverting, RevertStatus::Undoing] {
        let mut stage = Stage::with(|shell, _| {
            let state = shell.model.thread.as_mut().unwrap();
            changed_files(state, 0, Some(status));
        });
        for running in [true, false] {
            let window = &mut stage.window;
            for label in ["Branch in new thread", "Edit in a branch"] {
                let mut buttons = window.query_all_by_label(label);
                assert!(buttons.all(|button| button.accesskit_node().is_disabled() == running));
            }
            window.get_by_label("Thread actions").click();
            steps(window, 5);
            let in_menu = window.query_by_label("Branch thread").is_some();
            window.key_press(Key::Escape);
            steps(window, 5);
            window.key_press_modifiers(Modifiers::COMMAND, Key::K);
            steps(window, 5);
            let in_palette = window.query_by_label("Branch thread").is_some();
            window.key_press(Key::Escape);
            steps(window, 5);
            assert_eq!((in_menu, in_palette), (!running, !running));

            let state = window.state_mut().model.thread.as_mut().unwrap();
            let revert = state.checkpoints[0].revert.as_mut().unwrap();
            revert.status = RevertStatus::Reverted;
            steps(window, 5);
        }
    }
}
