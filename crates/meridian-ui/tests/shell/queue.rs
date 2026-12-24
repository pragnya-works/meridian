use super::harness;
use super::support::{now, shell_with_thread};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{Run, RunStatus, Thread};
use meridian_core::ids::RunId;
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

fn queued_thread(texts: &[&str]) -> (Shell, Thread, Vec<RunId>) {
    use meridian_core::domain::{Message, MessageRole, MessageStatus};
    use meridian_core::ids::MessageId;

    let (mut shell, _, thread) = shell_with_thread("Queued edits");
    let mut state = shell.model.thread.clone().unwrap();
    let run = |ordinal, status, trigger_message_id| Run {
        id: RunId::new(),
        thread_id: thread.id.clone(),
        ordinal,
        status,
        trigger_message_id,
        root_node_id: None,
        created_at: now(),
        started_at: Some(now()),
        completed_at: None,
        error: None,
        metadata: Default::default(),
    };
    state.runs.push(run(1, RunStatus::Running, None));
    let mut queued = vec![];
    for (index, text) in texts.iter().enumerate() {
        let message = Message {
            id: MessageId::new(),
            thread_id: thread.id.clone(),
            run_id: None,
            role: MessageRole::User,
            text: (*text).to_owned(),
            attachments: vec![],
            status: MessageStatus::Completed,
            created_at: now(),
            updated_at: now(),
        };
        let mut queued_run = run(
            index as u32 + 2,
            RunStatus::Queued,
            Some(message.id.clone()),
        );
        queued_run.started_at = None;
        queued.push(queued_run.id.clone());
        state.runs.push(queued_run);
        state.messages.push(message);
    }
    shell.model.thread = Some(state);
    (shell, thread, queued)
}

fn queued_editor<'h>(harness: &'h Harness<'_, Shell>) -> egui_kittest::Node<'h> {
    harness
        .query_all_by_role(Role::MultilineTextInput)
        .find(|node| node.accesskit_node().is_focused())
        .expect("the queued message editor has focus")
}

fn queued_edits(harness: &mut Harness<'_, Shell>) -> Vec<ClientCommand> {
    harness
        .state_mut()
        .take_commands()
        .into_iter()
        .filter(|command| matches!(command, ClientCommand::EditQueuedRun { .. }))
        .collect()
}

fn set_message_text(harness: &mut Harness<'_, Shell>, run_id: &RunId, text: &str) {
    let state = harness.state_mut().model.thread.as_mut().unwrap();
    let message_id = state
        .runs
        .iter()
        .find(|run| &run.id == run_id)
        .and_then(|run| run.trigger_message_id.clone())
        .unwrap();
    let message = state
        .messages
        .iter_mut()
        .find(|message| message.id == message_id)
        .unwrap();
    message.text = text.to_owned();
}

#[test]
fn queued_messages_open_an_inline_editor_that_saves_trimmed_text() {
    let (shell, thread, queued) = queued_thread(&["Fix the tests", "Then update the docs"]);
    let mut harness = harness(shell);
    harness.run();

    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Fix the tests”")
        .click();
    harness.run();
    assert_eq!(
        queued_editor(&harness).accesskit_node().value().as_deref(),
        Some("Fix the tests")
    );
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Edit queued message “Then update the docs”")
            .accesskit_node()
            .is_disabled(),
        "one queued message is edited at a time"
    );
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.query_by_label("Cancel edit").is_none());
    assert!(queued_edits(&mut harness).is_empty());

    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Fix the tests”")
        .click();
    harness.run();
    harness.key_press(egui::Key::Enter);
    harness.run();
    assert!(
        harness.query_by_label("Cancel edit").is_none(),
        "saving unchanged text just closes the editor"
    );
    assert!(queued_edits(&mut harness).is_empty());

    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Fix the tests”")
        .click();
    harness.run();
    queued_editor(&harness).type_text(" first  ");
    harness.run();
    harness.key_press(egui::Key::Enter);
    harness.run();
    let commands = queued_edits(&mut harness);
    assert!(
        matches!(
            commands.as_slice(),
            [ClientCommand::EditQueuedRun { thread_id, run_id, text }]
                if *thread_id == thread.id && *run_id == queued[0] && text == "Fix the tests first"
        ),
        "unexpected commands: {commands:?}"
    );
    harness.get_by_label("Saving…");
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Save")
            .accesskit_node()
            .is_disabled()
    );

    harness.state_mut().apply(ClientUpdate::QueuedRunEdited {
        run_id: queued[0].clone(),
        result: Ok(()),
    });
    harness.run();
    assert!(
        harness.query_by_label("Cancel edit").is_some(),
        "the editor stays until the saved text arrives"
    );
    set_message_text(&mut harness, &queued[0], "Fix the tests first");
    harness.run();
    assert!(harness.query_by_label("Cancel edit").is_none());
    harness.get_by_role_and_label(Role::Button, "Edit queued message “Fix the tests first”");
    assert_eq!(harness.state().composer_text(), Some(""));
}

#[test]
fn shift_enter_inserts_a_newline_in_the_queued_message_editor() {
    let (shell, _, _) = queued_thread(&["Fix the tests"]);
    let mut harness = harness(shell);
    harness.run();

    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Fix the tests”")
        .click();
    harness.run();
    harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    harness.run();
    queued_editor(&harness).type_text("and the docs");
    harness.run();

    assert_eq!(
        queued_editor(&harness).accesskit_node().value().as_deref(),
        Some("Fix the tests\nand the docs")
    );
    assert!(
        queued_edits(&mut harness).is_empty(),
        "shift+enter must not save the edit"
    );
    harness.get_by_label("Cancel edit");
}

#[test]
fn edits_that_lose_the_race_with_the_queue_move_into_the_composer() {
    let (shell, _, queued) = queued_thread(&["Summarize the crates"]);
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Summarize the crates”")
        .click();
    harness.run();
    queued_editor(&harness).type_text(" in one line");
    harness.run();
    harness.get_by_role_and_label(Role::Button, "Save").click();
    harness.run();
    harness.state_mut().take_commands();

    harness.state_mut().apply(ClientUpdate::QueuedRunEdited {
        run_id: queued[0].clone(),
        result: Err("run has already started".into()),
    });
    harness.run();
    harness.get_by_label("This message was sent before the edit was saved.");

    let state = harness.state_mut().model.thread.as_mut().unwrap();
    state
        .runs
        .iter_mut()
        .find(|run| run.id == queued[0])
        .unwrap()
        .status = RunStatus::Preparing;
    harness.run();
    assert!(harness.query_by_label("Cancel edit").is_none());
    assert_eq!(
        harness.state().composer_text(),
        Some("Summarize the crates in one line")
    );
    harness.get_by_label_contains("Your edited text is in the composer.");
}

#[test]
fn queued_edits_need_text_and_a_connection_and_survive_a_disconnect() {
    let (shell, _, queued) = queued_thread(&["Keep me"]);
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Keep me”")
        .click();
    harness.run();
    for _ in 0.."Keep me".len() {
        harness.key_press(egui::Key::Backspace);
    }
    harness.run();
    harness.get_by_label("A queued message needs text. Cancel it instead to drop it.");
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Save")
            .accesskit_node()
            .is_disabled()
    );
    harness.key_press(egui::Key::Enter);
    harness.run();
    assert!(queued_edits(&mut harness).is_empty());

    queued_editor(&harness).type_text("Keep me, but shorter");
    harness.run();
    harness.key_press(egui::Key::Enter);
    harness.run();
    assert_eq!(queued_edits(&mut harness).len(), 1);
    harness.state_mut().apply(ClientUpdate::Disconnected);
    harness.run();
    harness.get_by_label(
        "Connection lost before the edit was confirmed. Save again after Meridian reconnects.",
    );
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Save")
            .accesskit_node()
            .is_disabled(),
        "saving waits for the connection"
    );
    assert_eq!(
        queued_editor(&harness).accesskit_node().value().as_deref(),
        Some("Keep me, but shorter")
    );
    assert!(harness.state().composer_text().is_none_or(str::is_empty));
    let _ = queued;
}
