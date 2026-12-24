use super::agents::ReplyStep;
use super::desktop::{Desktop, final_reply};
use super::{LiveDesktop, live_desktop, next_run};
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{MessageRole, RunStatus, TurnItemKind};
use meridian_ui::model::ThreadStatus;

#[test]
fn desktop_queues_cancels_steers_and_resumes_live_followups() {
    use egui::accesskit::Role;

    let LiveDesktop {
        _data,
        runtime,
        orchestration,
        server,
        mut replies,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("First prompt");
    desktop.click("Send");
    let first = next_run(&runtime, &mut replies);
    first
        .steps
        .send(ReplyStep::Text("First is running"))
        .unwrap();
    desktop.wait_for_text("First is running");

    desktop.type_message("First in queue");
    desktop.window.key_press(egui::Key::Enter);
    desktop.draw();
    wait_for_prompt_status(&mut desktop, "First in queue", RunStatus::Queued);
    desktop.type_message("Steer this queued prompt");
    desktop.click("Queue message");
    wait_for_prompt_status(&mut desktop, "Steer this queued prompt", RunStatus::Queued);
    desktop
        .window
        .get_by_role_and_label(
            Role::Button,
            "Steer queued message “Steer this queued prompt”",
        )
        .click();
    desktop.draw();
    desktop.wait_for_text("First is running | steered with Steer this queued prompt");
    wait_for_prompt_status(
        &mut desktop,
        "Steer this queued prompt",
        RunStatus::Completed,
    );

    desktop.type_message("Second in queue");
    desktop.click("Queue message");
    wait_for_prompt_status(&mut desktop, "Second in queue", RunStatus::Queued);
    desktop.type_message("Remove this queued prompt");
    desktop.click("Queue message");
    wait_for_prompt_status(&mut desktop, "Remove this queued prompt", RunStatus::Queued);
    desktop
        .window
        .get_by_role_and_label(
            Role::Button,
            "Cancel queued message “Remove this queued prompt”",
        )
        .click();
    desktop.draw();
    wait_for_prompt_status(
        &mut desktop,
        "Remove this queued prompt",
        RunStatus::Cancelled,
    );
    assert!(
        desktop
            .window
            .query_by_label("Remove this queued prompt")
            .is_none()
    );

    desktop.type_message("Steer this draft");
    desktop
        .window
        .key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    desktop.draw();
    desktop.wait_for_text(
        "First is running | steered with Steer this queued prompt | steered with Steer this draft",
    );
    wait_for_prompt_status(&mut desktop, "Steer this draft", RunStatus::Completed);
    desktop.type_message("Provider rejects this steer");
    desktop.click("Steer active turn");
    wait_for_prompt_status(
        &mut desktop,
        "Provider rejects this steer",
        RunStatus::Steering,
    );
    wait_for_prompt_status(
        &mut desktop,
        "Provider rejects this steer",
        RunStatus::Queued,
    );
    desktop.type_message("Provider loses this acknowledgment");
    desktop.click("Steer active turn");
    wait_for_prompt_status(
        &mut desktop,
        "Provider loses this acknowledgment",
        RunStatus::Failed,
    );
    desktop
        .window
        .get_by_label_contains("Steering delivery could not be confirmed");
    assert!(
        replies.try_recv().is_err(),
        "queued prompts leave the provider turn alone"
    );
    first.steps.send(ReplyStep::Text(" and finishes")).unwrap();
    first.steps.send(ReplyStep::Finish).unwrap();

    let next = next_run(&runtime, &mut replies);
    assert_eq!(next.prompt, "First in queue");
    next.steps.send(ReplyStep::Finish).unwrap();
    let next = next_run(&runtime, &mut replies);
    assert_eq!(next.prompt, "Second in queue");
    wait_for_prompt_status(&mut desktop, "Second in queue", RunStatus::Running);
    desktop.click("Stop the agent");
    wait_for_prompt_status(&mut desktop, "Second in queue", RunStatus::Interrupted);
    desktop.window.get_by_label("Queue paused");
    assert!(replies.try_recv().is_err(), "Stop holds later queued work");
    desktop.click("Resume queue");
    let next = next_run(&runtime, &mut replies);
    assert_eq!(next.prompt, "Provider rejects this steer");
    wait_for_prompt_status(
        &mut desktop,
        "Provider rejects this steer",
        RunStatus::Running,
    );
    desktop.type_message("After a failed turn");
    desktop.click("Queue message");
    wait_for_prompt_status(&mut desktop, "After a failed turn", RunStatus::Queued);
    next.steps.send(ReplyStep::Fail).unwrap();
    wait_for_prompt_status(
        &mut desktop,
        "Provider rejects this steer",
        RunStatus::Failed,
    );
    desktop.window.get_by_label("Queue paused");
    desktop.click("Resume queue");
    let next = next_run(&runtime, &mut replies);
    assert_eq!(next.prompt, "After a failed turn");
    next.steps.send(ReplyStep::Finish).unwrap();
    wait_for_prompt_status(&mut desktop, "After a failed turn", RunStatus::Completed);

    let state = runtime.block_on(orchestration.load_thread(alpha)).unwrap();
    for text in ["Steer this queued prompt", "Steer this draft"] {
        assert!(
            state
                .messages
                .iter()
                .any(|message| message.text == text
                    && message.run_id.as_ref() == Some(&first.run_id))
        );
    }
    let first_reply = state
        .turn_items
        .iter()
        .find(|item| {
            item.run_id.as_ref() == Some(&first.run_id)
                && item.kind == TurnItemKind::AssistantMessage
        })
        .unwrap();
    let first_queued_prompt = state
        .turn_items
        .iter()
        .find(|item| item.text.as_deref() == Some("First in queue"))
        .unwrap();
    assert!(first_reply.ordinal < first_queued_prompt.ordinal);
    assert_eq!(state.active_run(), None);
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

fn wait_for_prompt_status(desktop: &mut Desktop, text: &str, status: RunStatus) {
    desktop.wait(&format!("{text} to become {status:?}"), |model| {
        model.thread.as_ref().is_some_and(|state| {
            state
                .messages
                .iter()
                .find(|message| message.role == MessageRole::User && message.text == text)
                .is_some_and(|message| {
                    state.runs.iter().any(|run| {
                        run.trigger_message_id.as_ref() == Some(&message.id) && run.status == status
                    })
                })
        })
    });
}

#[test]
fn switching_live_threads_preserves_both_runs_and_stop_targets_only_the_current_thread() {
    let LiveDesktop {
        _data,
        runtime,
        orchestration,
        server,
        mut replies,
        mut desktop,
        alpha,
        beta,
    } = live_desktop();
    let mut next_run = || next_run(&runtime, &mut replies);
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("Start Alpha");
    desktop.click("Send");
    let a = next_run();
    assert_eq!(a.thread_id, alpha);
    a.steps.send(ReplyStep::Text("Alpha started")).unwrap();
    desktop.wait_for_text("Alpha started");
    desktop.type_message("Draft stays with Alpha");
    assert_eq!(
        desktop.window.state().composer_text(),
        Some("Draft stays with Alpha")
    );
    desktop.window.get_by_label("Stop the agent");

    desktop.open("Beta thread", &beta);
    assert!(
        desktop
            .window
            .query_by_label_contains("Alpha started")
            .is_none()
    );
    assert_eq!(
        desktop.window.state().model.thread_status(&alpha),
        ThreadStatus::Working
    );
    assert_eq!(desktop.window.state().composer_text(), Some(""));
    desktop.type_message("Start Beta");
    desktop.click("Send");
    let b = next_run();
    assert_eq!(b.thread_id, beta);
    b.steps.send(ReplyStep::Text("Beta started")).unwrap();
    desktop.wait_for_text("Beta started");
    a.steps
        .send(ReplyStep::Text(" and continued in the background"))
        .unwrap();
    desktop.click("Alpha thread");
    desktop.click("Beta thread");
    desktop.click("Alpha thread");
    desktop.wait_for_text("Alpha started and continued in the background");
    assert_eq!(
        desktop
            .window
            .state()
            .model
            .thread
            .as_ref()
            .unwrap()
            .active_run()
            .unwrap()
            .id,
        a.run_id
    );
    assert_eq!(
        desktop.window.state().composer_text(),
        Some("Draft stays with Alpha")
    );

    desktop.open("Beta thread", &beta);
    a.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("Alpha finished in the background", |model| {
        model.thread_status(&alpha) == ThreadStatus::Idle
    });
    desktop.wait_for_text("Beta started");
    desktop.open("Alpha thread", &alpha);
    desktop.wait_for_text("Alpha started and continued in the background");
    desktop.click("Send");
    let stopped = next_run();
    assert_eq!(stopped.thread_id, alpha);
    stopped
        .steps
        .send(ReplyStep::Text("This reply will be stopped"))
        .unwrap();
    desktop.wait_for_text("This reply will be stopped");
    desktop.type_message("Keep another draft");
    desktop.click("Stop the agent");
    desktop.wait("only Alpha was stopped", |model| {
        model.thread_status(&alpha) == ThreadStatus::Idle
            && model.thread_status(&beta) == ThreadStatus::Working
    });
    assert_eq!(
        desktop.window.state().composer_text(),
        Some("Keep another draft")
    );
    desktop.open("Beta thread", &beta);
    b.steps
        .send(ReplyStep::Text(" and finished normally"))
        .unwrap();
    b.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait_for_text("Beta started and finished normally");
    desktop.wait("Beta finished", |model| {
        model.thread_status(&beta) == ThreadStatus::Idle
    });

    runtime.block_on(async {
        let alpha = orchestration.load_thread(alpha).await.unwrap();
        let beta = orchestration.load_thread(beta).await.unwrap();
        assert_eq!(
            alpha
                .runs
                .iter()
                .map(|run| (run.id.clone(), run.status))
                .collect::<Vec<_>>(),
            [
                (a.run_id, RunStatus::Completed),
                (stopped.run_id, RunStatus::Interrupted)
            ]
        );
        assert_eq!(
            beta.runs
                .iter()
                .map(|run| (run.id.clone(), run.status))
                .collect::<Vec<_>>(),
            [(b.run_id, RunStatus::Completed)]
        );
        assert_eq!(
            final_reply(&beta),
            Some("Beta started and finished normally")
        );
        server.shutdown().await.unwrap();
    });
}

#[test]
fn desktop_edits_a_queued_followup_and_the_agent_receives_the_new_text() {
    use egui::accesskit::Role;

    let LiveDesktop {
        _data,
        runtime,
        server,
        mut replies,
        mut desktop,
        alpha,
        ..
    } = live_desktop();
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("First prompt");
    desktop.click("Send");
    let first = next_run(&runtime, &mut replies);
    first
        .steps
        .send(ReplyStep::Text("First is running"))
        .unwrap();
    desktop.wait_for_text("First is running");

    desktop.type_message("Summarize the crates");
    desktop.window.key_press(egui::Key::Enter);
    desktop.draw();
    wait_for_prompt_status(&mut desktop, "Summarize the crates", RunStatus::Queued);
    desktop.click("Edit queued message “Summarize the crates”");
    desktop
        .window
        .query_all_by_role(Role::MultilineTextInput)
        .find(|node| node.accesskit_node().is_focused())
        .expect("the queued message editor has focus")
        .type_text(" in one line each");
    desktop.draw();
    desktop.window.key_press(egui::Key::Enter);
    desktop.draw();
    wait_for_prompt_status(
        &mut desktop,
        "Summarize the crates in one line each",
        RunStatus::Queued,
    );
    desktop.wait_until("the editor to close after the save", |desktop| {
        desktop.window.query_by_label("Cancel edit").is_none()
    });
    desktop.window.get_by_role_and_label(
        Role::Button,
        "Edit queued message “Summarize the crates in one line each”",
    );

    first.steps.send(ReplyStep::Finish).unwrap();
    let edited = next_run(&runtime, &mut replies);
    assert_eq!(edited.prompt, "Summarize the crates in one line each");
    wait_for_prompt_status(
        &mut desktop,
        "Summarize the crates in one line each",
        RunStatus::Running,
    );
    assert!(
        desktop
            .window
            .query_by_label_contains("Edit queued message")
            .is_none(),
        "a started message can no longer be edited"
    );
    edited.steps.send(ReplyStep::Finish).unwrap();
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}
