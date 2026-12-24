use super::{field, harness, painted};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_provider::ProviderRegistry;
use meridian_server::Runtime;
use meridian_server::transport::{TransportConfig, serve};
use meridian_store::Store;
use meridian_ui::client::UiClient;
use meridian_ui::model::ConnectionState;
use meridian_ui::shell::Shell;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Desktop {
    window: Harness<'static, Shell>,
    client: UiClient,
}

impl Desktop {
    fn draw(&mut self) {
        self.window.run_steps(3);
        for command in self.window.state_mut().take_commands() {
            self.client.send(command);
        }
    }

    fn wait(&mut self, reason: &str, until: impl Fn(&Harness<'_, Shell>) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        self.draw();
        while !until(&self.window) {
            let update = self
                .client
                .updates
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for {reason}; errors: {:?}",
                        self.window.state().model.errors
                    )
                });
            self.window.state_mut().apply(update);
            self.draw();
        }
    }

    fn row(&self, name: &str) -> bool {
        self.window
            .query_by_role_and_label(Role::Button, name)
            .is_some()
    }
}

#[test]
fn projects_are_added_from_typed_paths_and_the_panel_on_a_real_server() {
    let data = tempfile::tempdir().unwrap();
    let code = data.path().join("code");
    let design = code.join("Design workspace");
    std::fs::create_dir_all(design.join(".git")).unwrap();
    std::fs::write(design.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let notes = code.join("Design notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(code.join("Design.txt"), "not a folder").unwrap();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (orchestration, server) = runtime.block_on(async {
        let store = Store::open(data.path().join("state.sqlite")).await.unwrap();
        let orchestration = Runtime::with_workspace(
            store,
            ProviderRegistry::default(),
            data.path().into(),
            false,
        )
        .await
        .unwrap();
        let server = serve(
            orchestration.clone(),
            TransportConfig {
                bind_addr: "127.0.0.1:0".parse().unwrap(),
                auth_token: None,
            },
        )
        .await
        .unwrap();
        (orchestration, server)
    });
    let picked = Rc::new(Cell::new(None::<PathBuf>));
    let answer = picked.clone();
    let shell = Shell::default().with_folder_picker(Box::new(move || answer.take()));
    let mut desktop = Desktop {
        window: harness(shell),
        client: UiClient::connect(
            format!("http://{}", server.local_addr()),
            String::new(),
            Arc::new(|| {}),
        ),
    };
    desktop.wait("connection", |window| {
        window.state().model.connection == ConnectionState::Connected
    });

    desktop
        .window
        .get_by_role_and_label(Role::Button, "Paste a path")
        .click();
    desktop.draw();
    let typed = format!("{}/Design w", code.display());
    field(&desktop.window).unwrap().type_text(&typed);
    desktop.wait("completions", |_| true);
    desktop.wait("the matching folder", |window| {
        window
            .query_by_role_and_label(Role::Button, "Design workspace")
            .is_some()
    });
    assert!(!desktop.row("Design notes"), "only names that match");
    assert!(painted(&desktop.window, "main"), "its branch is read");
    desktop.window.key_press(egui::Key::Enter);
    desktop.wait("the saved project", |window| {
        window.state().model.selected_project().is_some()
    });
    let projects = runtime.block_on(orchestration.list_projects()).unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].title, "Design workspace");
    assert_eq!(Path::new(&projects[0].workspace_root), design.as_path());
    assert!(field(&desktop.window).is_none());

    desktop
        .window
        .get_by_role_and_label(Role::Button, "Add")
        .click();
    desktop.draw();
    field(&desktop.window)
        .unwrap()
        .type_text(&design.display().to_string());
    desktop.wait("the open project", |window| {
        painted(window, "Already added")
    });
    desktop.window.key_press(egui::Key::Enter);
    desktop.draw();
    assert_eq!(
        runtime
            .block_on(orchestration.list_projects())
            .unwrap()
            .len(),
        1
    );

    desktop
        .window
        .get_by_role_and_label(Role::Button, "Add")
        .click();
    desktop.draw();
    let typo = format!("{}/Design workspaec", code.display());
    field(&desktop.window).unwrap().type_text(&typo);
    desktop.wait("the missing folder", |window| {
        window.query_by_label("No matching folders").is_some()
    });
    desktop.window.key_press(egui::Key::Enter);
    let problem = format!("No folder at {typo}. Did you mean Design workspace?");
    desktop.wait("the explanation", |window| {
        window.query_by_label(&problem).is_some()
    });
    assert_eq!(
        runtime
            .block_on(orchestration.list_projects())
            .unwrap()
            .len(),
        1
    );

    picked.set(Some(notes.clone()));
    desktop
        .window
        .key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::O);
    desktop.wait("the picked project", |window| {
        window.state().model.projects.len() == 2
    });
    let projects = runtime.block_on(orchestration.list_projects()).unwrap();
    assert!(
        projects
            .iter()
            .any(|project| Path::new(&project.workspace_root) == notes.as_path())
    );
    let selected = desktop.window.state().model.selected_project().unwrap();
    assert_eq!(Path::new(&selected.workspace_root), notes.as_path());

    drop(desktop);
    runtime.block_on(server.shutdown()).unwrap();
}
