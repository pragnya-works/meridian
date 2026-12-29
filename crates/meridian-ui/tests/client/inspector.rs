use super::agents::ReplyStep;
use super::desktop::final_reply;
use super::{LiveDesktop, live_desktop, live_desktop_with_shell, next_run};
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{RunStatus, TurnItemKind};
use meridian_ui::shell::Shell;

#[cfg(unix)]
#[test]
fn file_inspector_follows_tool_diffs_and_reply_links_over_the_real_connection() {
    use egui::accesskit::Role;
    use serde_json::json;

    let LiveDesktop {
        _data,
        runtime,
        server,
        mut desktop,
        alpha,
        beta,
        mut replies,
        ..
    } = live_desktop_with_shell(Shell::default().with_local_apps(true), |_| {});
    let path = _data.path().join("notes.txt");
    let contents = format!(
        "current file body\nsecond line\n{}final file line\n",
        "\n".repeat(137)
    );
    std::fs::write(&path, &contents).unwrap();
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("Inspect and summarize the workspace");
    desktop.click("Send");
    let turn = next_run(&runtime, &mut replies);
    for (title, payload) in [
        (
            "notes.txt",
            json!({"kind":"read","locations":[{"path":"notes.txt","line":0}]}),
        ),
        (
            "Edit notes.txt",
            json!({"kind":"edit","changes":[{"path":"notes.txt","diff":"@@ -1 +1 @@\n-before\n+after\n"}]}),
        ),
        (
            "Edit another.txt",
            json!({"kind":"edit","changes":[{"path":"another.txt","diff":"@@ -1 +1 @@\n-old\n+new\n"}]}),
        ),
    ] {
        turn.steps.send(ReplyStep::Tool(title, payload)).unwrap();
    }
    let reply = "Open [the final line](notes.txt#L140) for context.";
    turn.steps.send(ReplyStep::Text(reply)).unwrap();
    turn.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("tool calls and final reply", |model| {
        model.thread.as_ref().is_some_and(|state| {
            state
                .turn_items
                .iter()
                .filter(|item| item.kind == TurnItemKind::ToolCall)
                .count()
                == 3
                && final_reply(state) == Some(reply)
                && state
                    .runs
                    .iter()
                    .any(|run| run.status == RunStatus::Completed)
        })
    });
    desktop.window.set_size(egui::vec2(1280.0, 820.0));
    desktop.draw();
    desktop.click("View file: notes.txt");
    desktop.wait_until("the inspector opens", |desktop| {
        desktop.window.query_by_label("Close file viewer").is_some()
    });
    desktop.wait_until("the current file contents", |desktop| {
        desktop.window.query_by_label("current file body").is_some()
    });
    assert!(
        desktop
            .window
            .query_by_label_contains("Read-only")
            .is_some(),
        "the file view must say it is read-only"
    );
    let first = desktop.window.get_by_label("current file body").rect();
    let second = desktop.window.get_by_label("second line").rect();
    assert_eq!(
        second.top() - first.top(),
        20.0,
        "virtual and painted row pitch must match"
    );
    let states = ["Open in ", "Reveal in ", "Loading apps", "No app"];
    let editor = desktop.window.get_all_by_role(Role::Button).find(|node| {
        let label = node.accesskit_node().label().unwrap_or_default();
        states.iter().any(|state| label.starts_with(state))
    });
    let editor = editor.expect("the open control is present");
    let label = editor.accesskit_node().label().unwrap_or_default();
    let ready = states[..2].iter().any(|state| label.starts_with(state));
    assert_eq!(editor.rect().width(), if ready { 36.0 } else { 60.0 });
    if ready {
        assert_eq!(
            desktop.window.get_by_label("Choose an app").rect().width(),
            24.0
        );
    }
    assert!(
        desktop
            .window
            .query_by_role_and_label(Role::Button, "Open in a local app")
            .is_none(),
        "the remote-workspace button must not appear for a local workspace"
    );
    assert_eq!(
        desktop
            .window
            .get_all_by_role(Role::MultilineTextInput)
            .count(),
        1
    );
    desktop.click("Close file viewer");

    desktop.click("File changes: Edit notes.txt");
    desktop.click("View diff: notes.txt");
    desktop.window.get_by_label("after");
    desktop.click("Back to changed files");
    desktop
        .window
        .get_by_label("2 files changed while the agent was working");
    desktop.click("another.txt");
    desktop.window.get_by_label("new");
    desktop.window.set_size(egui::vec2(860.0, 560.0));
    desktop.draw();
    for label in ["Close file viewer", "Send"] {
        let rect = desktop.window.get_by_label(label).rect();
        assert!(
            rect.left() >= 0.0 && rect.right() <= 860.0,
            "{label}: {rect:?}"
        );
    }
    let editor = desktop
        .window
        .get_all_by_role(Role::Button)
        .find(|node| {
            let label = node.accesskit_node().label().unwrap_or_default();
            states.iter().any(|state| label.starts_with(state))
        })
        .expect("the open control is present");
    let rect = editor.rect();
    assert!(
        rect.left() >= 0.0 && rect.right() <= 860.0,
        "open control: {rect:?}"
    );
    let workspace_path = desktop
        .window
        .get_by_label(_data.path().to_str().unwrap())
        .rect();
    assert!(
        workspace_path.left() >= 0.0 && workspace_path.right() <= 860.0,
        "composer footer workspace path must stay in bounds: {workspace_path:?}"
    );
    desktop.click("Close file viewer");
    desktop.window.set_size(egui::vec2(1280.0, 820.0));
    desktop.draw();
    desktop.window.get_by_label("the final line").scroll_to_me();
    desktop.draw();
    desktop.window.get_by_label("the final line").click();
    desktop.draw();
    desktop.window.get_by_label("Close file viewer");
    desktop.wait_until("the file opened from the reply", |desktop| {
        desktop
            .window
            .query_by_label("final file line")
            .is_some_and(|node| {
                let rect = node.rect();
                rect.top() > 0.0 && rect.bottom() <= 820.0
            })
    });
    desktop.open("Beta thread", &beta);
    assert!(desktop.window.query_by_label("Close file viewer").is_none());
    assert_eq!(std::fs::read_to_string(path).unwrap(), contents);
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn file_inspector_previews_markdown_and_images_inside_and_outside_the_workspace() {
    use egui::accesskit::Role;
    use serde_json::json;

    let LiveDesktop {
        _data,
        runtime,
        server,
        mut desktop,
        alpha,
        mut replies,
        ..
    } = live_desktop();
    std::fs::write(
        _data.path().join("RELEASE.md"),
        "# Release notes\n\n- Faster **sidebar**\n",
    )
    .unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let image_path = elsewhere.path().join("crop-2.png");
    let mut png = std::io::Cursor::new(vec![]);
    image::RgbaImage::from_pixel(6, 4, image::Rgba([40, 120, 220, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    std::fs::write(&image_path, png.into_inner()).unwrap();
    let image_path = image_path.to_str().unwrap().to_owned();

    desktop.open("Alpha thread", &alpha);
    desktop.type_message("Write the release notes and take a screenshot");
    desktop.click("Send");
    let turn = next_run(&runtime, &mut replies);
    turn.steps
        .send(ReplyStep::Tool(
            "RELEASE.md",
            json!({"kind":"read","locations":[{"path":"RELEASE.md"}]}),
        ))
        .unwrap();
    turn.steps
        .send(ReplyStep::Tool(
            "crop-2.png",
            json!({"kind":"read","locations":[{"path": image_path}]}),
        ))
        .unwrap();
    turn.steps.send(ReplyStep::Text("Done.")).unwrap();
    turn.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait("both reads", |model| {
        model.thread.as_ref().is_some_and(|state| {
            final_reply(state) == Some("Done.")
                && state
                    .turn_items
                    .iter()
                    .filter(|item| item.kind == TurnItemKind::ToolCall)
                    .count()
                    == 2
        })
    });
    desktop.window.set_size(egui::vec2(1280.0, 820.0));
    desktop.draw();

    desktop.click("View file: RELEASE.md");
    desktop.wait_until("the rendered Markdown", |desktop| {
        desktop.window.query_by_label("Release notes").is_some()
    });
    desktop.click("Raw");
    desktop.window.get_by_label("# Release notes");
    desktop.click("Close file viewer");

    desktop.click(&format!("View file: {image_path}"));
    desktop.wait_until("the decoded image", |desktop| {
        desktop
            .window
            .query_by_label_contains("PNG · 6 × 4")
            .is_some()
    });
    let image = desktop
        .window
        .get_by_role_and_label(Role::Image, "crop-2.png")
        .rect();
    assert!(image.width() > 0.0 && image.height() > 0.0, "{image:?}");
    assert!(desktop.window.query_by_label("Can’t load file").is_none());
    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}

#[test]
fn reloading_a_file_over_the_real_connection_keeps_it_on_screen_until_the_new_copy_arrives() {
    use meridian_ui::client::ClientUpdate;
    use serde_json::json;

    let LiveDesktop {
        _data,
        runtime,
        server,
        mut desktop,
        alpha,
        mut replies,
        ..
    } = live_desktop();
    let path = _data.path().join("notes.txt");
    std::fs::write(&path, "first draft\n").unwrap();
    desktop.open("Alpha thread", &alpha);
    desktop.type_message("Read the notes");
    desktop.click("Send");
    let turn = next_run(&runtime, &mut replies);
    turn.steps
        .send(ReplyStep::Tool(
            "notes.txt",
            json!({"kind":"read","locations":[{"path":"notes.txt"}]}),
        ))
        .unwrap();
    turn.steps.send(ReplyStep::Text("Read them.")).unwrap();
    turn.steps.send(ReplyStep::Finish).unwrap();
    desktop.wait_for_text("Read them.");
    desktop.window.set_size(egui::vec2(1280.0, 820.0));
    desktop.draw();
    desktop.click("View file: notes.txt");
    desktop.wait_until("the first draft", |desktop| {
        desktop.window.query_by_label("first draft").is_some()
    });
    let text = desktop.window.get_by_label("first draft").rect();

    std::fs::write(&path, "second draft\n").unwrap();
    desktop.click_once("Reload file");
    assert!(desktop.window.query_by_label("Loading file…").is_none());
    assert_eq!(desktop.window.get_by_label("first draft").rect(), text);
    loop {
        let update = desktop.next_update("the reloaded file");
        let file = matches!(&update, ClientUpdate::WorkspaceFile { .. });
        desktop.window.state_mut().apply(update);
        desktop.frame();
        if file {
            break;
        }
        assert!(desktop.window.query_by_label("Loading file…").is_none());
        assert_eq!(desktop.window.get_by_label("first draft").rect(), text);
    }
    assert!(desktop.window.query_by_label("first draft").is_none());
    assert_eq!(
        desktop.window.get_by_label("second draft").rect().top(),
        text.top()
    );

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}
