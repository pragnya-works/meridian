use super::{Chat, click, painted, shows, support};
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{PermissionDecision, ProviderRequestKind, RunStatus};
use meridian_ui::client::ClientCommand;
use serde_json::json;

#[test]
fn answers_fit_the_card_at_every_width() {
    for width in [1280.0, 860.0] {
        let mut chat = Chat::new(RunStatus::Waiting);
        let launch = chat.call(None, "Fix the build");
        chat.ask(&launch, ProviderRequestKind::Command, "make clean");
        let state = chat.shell.model.thread.as_mut().unwrap();
        state.runtime_requests[0].payload = Some(json!({"options": [{"kind": "allow_always"}]}));
        let mut harness = chat.open();
        harness.set_size(egui::vec2(width, 900.0));
        harness.run_steps(8);
        let answers = ["Decline", "Always allow", "Allow for session", "Allow"]
            .map(|label| harness.get_by_label(label).rect());
        for (index, answer) in answers.iter().enumerate() {
            assert!(answer.left() >= 0.0 && answer.right() <= width, "{width}");
            let others = &answers[index + 1..];
            assert!(others.iter().all(|other| !other.intersects(*answer)));
        }
        let row = harness.get_by_label("Sub-agent: Fix the build").rect();
        let question = painted(&harness, "Run this command?")[0];
        let card = harness
            .output()
            .shapes
            .iter()
            .flat_map(|clipped| match &clipped.shape {
                egui::Shape::Vec(group) => group.as_slice(),
                shape => std::slice::from_ref(shape),
            })
            .filter_map(|shape| match shape {
                egui::Shape::Rect(shape) if shape.stroke.width > 0.0 => Some(shape.rect),
                _ => None,
            })
            .find(|card| card.contains_rect(question) && card.contains_rect(answers[0]))
            .expect("the request has a card");
        let aside = (
            card.x_range().min - row.left(),
            card.x_range().max - row.right(),
        );
        assert!(
            aside.0.abs() <= 1.0 && aside.1.abs() <= 1.0,
            "{width}: {aside:?}"
        );
        if width == 1280.0 {
            assert!(answers.is_sorted_by(|a, b| a.right() < b.left()));
        }
    }
}

#[test]
fn the_primary_answer_allows_once() {
    for (label, decision) in [
        ("Allow", PermissionDecision::Accept),
        ("Allow for session", PermissionDecision::AcceptForSession),
        ("Decline", PermissionDecision::Decline),
    ] {
        let mut chat = Chat::new(RunStatus::Waiting);
        let launch = chat.call(None, "Fix the build");
        chat.ask(&launch, ProviderRequestKind::Command, "make clean");
        let mut harness = chat.open();
        click(&mut harness, label);
        let sent = harness.state_mut().take_commands();
        assert!(
            sent.iter().any(|command| matches!(
                command,
                ClientCommand::ResolvePermission { decision: sent, .. } if *sent == decision
            )),
            "{label}"
        );
    }
}

#[test]
fn an_approval_names_its_sub_agent_while_the_work_is_folded() {
    let mut chat = Chat::new(RunStatus::Waiting);
    let launch = chat.call(None, "Fix the build");
    chat.call(Some(&launch), "Run make");
    chat.ask(&launch, ProviderRequestKind::Command, "make clean");
    let mut harness = chat.open();
    assert!(shows(&harness, "Run this command?"));
    assert!(shows(&harness, "make clean"));
    assert_eq!(painted(&harness, "Fix the build").len(), 2);

    let state = harness.state_mut().model.thread.as_mut().unwrap();
    let request = &mut state.runtime_requests[0];
    request.resolved_at = Some(support::now());
    request.decision = Some(PermissionDecision::Accept);
    harness.run_steps(4);
    assert!(!shows(&harness, "make clean"));
    click(&mut harness, "Sub-agent: Fix the build");
    assert!(shows(&harness, "Allowed"));
    assert!(shows(&harness, "make clean"));
}

#[test]
fn a_question_names_its_sub_agent() {
    let mut chat = Chat::new(RunStatus::Waiting);
    let launch = chat.call(None, "Plan the release");
    chat.ask(&launch, ProviderRequestKind::UserInput, "Which channel?");
    let harness = chat.open();
    assert!(shows(&harness, "Agent question"));
    assert_eq!(painted(&harness, "Plan the release").len(), 2);
}
