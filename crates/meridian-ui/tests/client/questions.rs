use super::agents::QuestionProvider;
use super::desktop::Desktop;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{InteractionMode, ModelSelection, RuntimeMode};
use meridian_core::ids::{ProjectId, ThreadId};
use meridian_core::user_input::{Answer, AnswerText, InputStatus};
use meridian_provider::ProviderRegistry;
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::{CreateProjectInput, CreateThreadInput, Runtime};
use meridian_store::Store;
use meridian_ui::client::UiClient;
use meridian_ui::model::ThreadStatus;
use meridian_ui::shell::Shell;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

fn painted_text_metrics(output: &egui::FullOutput, needle: &str) -> (egui::Pos2, egui::Vec2) {
    output
        .shapes
        .iter()
        .find_map(|clipped| {
            if let egui::epaint::Shape::Text(text) = &clipped.shape
                && text.galley.text() == needle
            {
                Some((text.pos, text.galley.size()))
            } else {
                None
            }
        })
        .unwrap_or_else(|| panic!("missing painted text {needle:?}"))
}

fn painted_text_center_y(output: &egui::FullOutput, needle: &str) -> f32 {
    let (pos, size) = painted_text_metrics(output, needle);
    pos.y + size.y / 2.0
}

fn assert_vertically_centered(
    output: &egui::FullOutput,
    needle: &str,
    bounds: egui::accesskit::Rect,
) {
    let input_center = (bounds.y0 + bounds.y1) / 2.0;
    let text_center = f64::from(painted_text_center_y(output, needle));
    assert!(
        (text_center - input_center).abs() <= 0.51,
        "{needle:?} center {text_center}, input center {input_center}"
    );
}

#[test]
fn desktop_answers_a_pending_form_across_websocket_and_keeps_the_reply_out_of_events() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let (answers, mut observed) = mpsc::unbounded_channel();
    let (runtime, server, thread_id) = rt.block_on(async {
        let mut registry = ProviderRegistry::default();
        registry.register(Arc::new(QuestionProvider(answers)));
        let runtime = Runtime::new(Store::open_in_memory().await.unwrap(), registry)
            .await
            .unwrap();
        let project_id = ProjectId::new();
        runtime
            .create_project(CreateProjectInput {
                project_id: project_id.clone(),
                title: "Questions project".into(),
                workspace_root: std::env::temp_dir().display().to_string(),
            })
            .await
            .unwrap();
        let thread_id = ThreadId::new();
        runtime
            .create_thread(CreateThreadInput {
                thread_id: thread_id.clone(),
                project_id,
                title: "Question round trip".into(),
                model_selection: ModelSelection {
                    provider_instance_id: "question-test".into(),
                    model: None,
                    options: Default::default(),
                },
                runtime_mode: RuntimeMode::FullAccess,
                interaction_mode: InteractionMode::Default,
                branch: None,
                worktree_path: None,
                worktree_isolation: false,
                initial_message: None,
            })
            .await
            .unwrap();
        let server = serve(
            runtime.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: Some("question-ui-test".into()),
            },
        )
        .await
        .unwrap();
        (runtime, server, thread_id)
    });
    let launch = || Desktop {
        window: egui_kittest::Harness::builder()
            .with_size(egui::vec2(860.0, 560.0))
            .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), Shell::default()),
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            "question-ui-test".into(),
            Arc::new(|| {}),
        ),
    };
    let mut desktop = launch();
    desktop.wait("thread list", |model| {
        model.threads.iter().any(|thread| thread.id == thread_id) && !model.projects.is_empty()
    });
    desktop.open("Question round trip", &thread_id);
    desktop.type_message("Ask me before choosing.");
    desktop.click("Send");
    desktop.wait("question", |model| {
        model.thread_status(&thread_id) == ThreadStatus::NeedsInput
    });
    let id = desktop
        .window
        .state()
        .model
        .thread
        .as_ref()
        .unwrap()
        .runtime_requests[0]
        .id
        .clone();
    assert!(observed.try_recv().is_err());
    let invalid = [(
        "unknown".to_owned(),
        Answer {
            choices: vec![99],
            text: None,
        },
    )]
    .into_iter()
    .collect();
    assert!(
        rt.block_on(runtime.resolve_user_input(thread_id.clone(), id.clone(), Some(invalid)))
            .is_err()
    );
    assert!(
        rt.block_on(runtime.resolve_user_input(ThreadId::new(), id.clone(), None))
            .is_err()
    );
    assert!(
        rt.block_on(runtime.resolve_permission(
            thread_id.clone(),
            id.clone(),
            meridian_core::domain::PermissionDecision::Accept
        ))
        .is_err()
    );
    drop(desktop);

    let mut desktop = launch();
    desktop.wait("reconnected thread list", |model| {
        model.threads.iter().any(|thread| thread.id == thread_id) && !model.projects.is_empty()
    });
    desktop.open("Question round trip", &thread_id);
    desktop.window.get_by_label("Agent question");
    desktop.window.get_by_label("1 of 3");
    assert!(
        desktop
            .window
            .query_by_label("Agent asked for input")
            .is_none()
    );
    let next = desktop.window.get_by_label("Next");
    assert!(next.accesskit_node().is_disabled());
    let next_bounds = next.accesskit_node().bounding_box().unwrap();
    let first = desktop.window.get_by_label("Storage option 1");
    first.hover();
    desktop.window.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -1200.0),
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
        phase: egui::TouchPhase::Move,
    });
    desktop.window.run();
    assert_eq!(
        desktop
            .window
            .get_by_label("Next")
            .accesskit_node()
            .bounding_box(),
        Some(next_bounds)
    );
    let row = desktop
        .window
        .get_by_role_and_label(egui::accesskit::Role::RadioButton, "Postgres");
    assert_eq!(
        row.accesskit_node().description().as_deref(),
        Some("Shared and relational")
    );
    let row_bounds = row.accesskit_node().bounding_box().unwrap();
    assert!(
        row_bounds.y1 < next_bounds.y0,
        "{row_bounds:?}, {next_bounds:?}"
    );
    let pos = egui::pos2((row_bounds.x1 - 12.0) as f32, (row_bounds.y1 - 8.0) as f32);
    desktop.window.hover_at(pos);
    desktop.window.drag_at(pos);
    desktop.window.drop_at(pos);
    desktop.draw();
    assert!(
        !desktop
            .window
            .get_by_label("Next")
            .accesskit_node()
            .is_disabled()
    );
    let note = desktop.window.get_by_role_and_label(
        egui::accesskit::Role::MultilineTextInput,
        "Custom answer or note",
    );
    let note_bounds = note.accesskit_node().bounding_box().unwrap();
    assert_eq!(note_bounds.y1 - note_bounds.y0, 38.0);
    note.click();
    note.type_text("Use the existing replica");
    desktop.draw();
    assert_vertically_centered(
        desktop.window.output(),
        "Use the existing replica",
        note_bounds,
    );
    desktop.click("Next");
    desktop.window.get_by_label("2 of 3");
    desktop.window.get_by_label("What constraints apply?");
    desktop.click("Back");
    desktop.click("Next");
    let written = desktop.window.get_by_role_and_label(
        egui::accesskit::Role::MultilineTextInput,
        "Write your answer",
    );
    let written_bounds = written.accesskit_node().bounding_box().unwrap();
    assert_eq!(written_bounds.y1 - written_bounds.y0, 58.0);
    written.click();
    written.type_text("Canary in staging");
    desktop.draw();
    let (written_pos, _) = painted_text_metrics(desktop.window.output(), "Canary in staging");
    assert!(
        (f64::from(written_pos.x) - written_bounds.x0).abs() <= 0.01
            && (f64::from(written_pos.y) - written_bounds.y0).abs() <= 0.01,
        "written text starts at {written_pos:?}, input bounds {written_bounds:?}"
    );
    desktop.click("Next");
    desktop.window.get_by_label("3 of 3");
    desktop.window.get_by_label("How should we deploy?");
    desktop.click("Back");
    desktop.click("Next");
    let input = desktop
        .window
        .get_by_role_and_label(egui::accesskit::Role::PasswordInput, "Private answer");
    let input_bounds = input.accesskit_node().bounding_box().unwrap();
    assert_eq!(input_bounds.y1 - input_bounds.y0, 38.0);
    let footer_bounds = desktop
        .window
        .get_by_label("Send answers")
        .accesskit_node()
        .bounding_box()
        .unwrap();
    assert!(
        input_bounds.y1 < footer_bounds.y0,
        "{input_bounds:?} overlaps {footer_bounds:?}"
    );
    input.click();
    input.type_text("Deploy token canary");
    desktop.draw();
    let masked: String = std::iter::repeat_n(
        egui::epaint::text::PASSWORD_REPLACEMENT_CHAR,
        "Deploy token canary".chars().count(),
    )
    .collect();
    assert_vertically_centered(desktop.window.output(), &masked, input_bounds);
    let submit = desktop.window.get_by_label("Send answers");
    assert!(!submit.accesskit_node().is_disabled());
    let rect = submit.accesskit_node().bounding_box().unwrap();
    assert!(
        rect.x0 > 268.0 && rect.x1 < 860.0 && rect.y1 < 560.0,
        "{rect:?}"
    );
    submit.click();
    desktop.draw();
    let received = rt
        .block_on(async { tokio::time::timeout(Duration::from_secs(60), observed.recv()).await })
        .unwrap()
        .unwrap();
    assert_eq!(received["store"].choices, vec![12]);
    assert_eq!(
        received["store"].text,
        Some(AnswerText("Use the existing replica".into()))
    );
    assert_eq!(
        received["details"].text,
        Some(AnswerText("Canary in staging".into()))
    );
    assert_eq!(
        received["custom"].text,
        Some(AnswerText("Deploy token canary".into()))
    );
    desktop.wait("question sent", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state.runtime_requests[0].input_status == Some(InputStatus::Sent)
                && state.active_run().is_none()
        })
    });
    desktop.window.get_by_label("Answers sent");
    assert!(
        rt.block_on(runtime.resolve_user_input(thread_id, id, None))
            .is_err()
    );
    let events = rt.block_on(runtime.events_after(0, 200)).unwrap();
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("Deploy token canary")
    );
    drop(desktop);
    rt.block_on(server.shutdown()).unwrap();
}
