//! Adding a project: the popover, its folder listing, the stand-in row while
//! the server confirms, dropped folders, the folder panel, and the whole
//! path against a real server.

use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::ids::ProjectId;
use meridian_provider::ProviderRegistry;
use meridian_server::Runtime;
use meridian_server::transport::{TransportConfig, serve};
use meridian_server::workspace_files::folders::{Folder, FolderListing};
use meridian_store::Store;
use meridian_ui::client::{ClientCommand, ClientUpdate, UiClient};
use meridian_ui::model::ConnectionState;
use meridian_ui::shell::Shell;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod support;
use support::{project, shell_with_thread};

fn harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size(egui::vec2(1000.0, 620.0))
        .build_ui_state(|ui, shell| shell.ui(ui), shell)
}

/// Frames enough for a click, its popover and its focus to settle. The
/// pending row's spinner keeps asking for frames, so `run` would not end.
fn settle(harness: &mut Harness<'_, Shell>) {
    harness.run_steps(4);
}

fn field<'a>(harness: &'a Harness<'_, Shell>) -> Option<egui_kittest::Node<'a>> {
    harness.query_by_role_and_label(Role::TextInput, "Folder path")
}

fn field_value(harness: &Harness<'_, Shell>) -> Option<String> {
    field(harness).and_then(|node| node.accesskit_node().value())
}

fn painted(harness: &Harness<'_, Shell>, text: &str) -> bool {
    harness
        .output()
        .shapes
        .iter()
        .any(|entry| matches!(&entry.shape, Shape::Text(shape) if shape.galley.job.text == text))
}

fn folder(name: &str, path: &str) -> Folder {
    Folder {
        name: name.to_owned(),
        path: path.to_owned(),
        repository: true,
        branch: Some("main".to_owned()),
        project: false,
    }
}

fn folder_queries(commands: &[ClientCommand]) -> Vec<&str> {
    commands
        .iter()
        .filter_map(|command| match command {
            ClientCommand::ListFolders { query } => Some(query.as_str()),
            _ => None,
        })
        .collect()
}

fn created(commands: &[ClientCommand]) -> Vec<(ProjectId, String, String)> {
    commands
        .iter()
        .filter_map(|command| match command {
            ClientCommand::CreateProject {
                project_id,
                title,
                workspace_root,
            } => Some((project_id.clone(), title.clone(), workspace_root.clone())),
            _ => None,
        })
        .collect()
}

fn answer(harness: &mut Harness<'_, Shell>, query: &str, listing: FolderListing) {
    harness.state_mut().apply(ClientUpdate::Folders {
        query: query.to_owned(),
        result: Ok(listing),
    });
    settle(harness);
}

/// Opens the popover from the sidebar and answers its first query with
/// `recent`.
fn open(harness: &mut Harness<'_, Shell>, recent: Vec<Folder>) {
    harness.get_by_role_and_label(Role::Button, "Add").click();
    settle(harness);
    let commands = harness.state_mut().take_commands();
    assert_eq!(folder_queries(&commands), [""]);
    answer(harness, "", FolderListing::Recent { folders: recent });
}

fn type_into_field(harness: &mut Harness<'_, Shell>, text: &str) {
    field(harness)
        .expect("the popover's field is shown")
        .type_text(text);
    settle(harness);
}

#[test]
fn the_add_button_opens_a_focused_popover_that_closes_by_key_click_or_toggle() {
    let (shell, _, _) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    settle(&mut harness);
    assert!(field(&harness).is_none());

    open(&mut harness, vec![folder("atlas", "/srv/code/atlas")]);
    let empty = field(&harness).unwrap().accesskit_node();
    assert!(empty.is_focused());
    assert_eq!(
        empty.placeholder(),
        Some("Paste a path or type ~/ to find a folder")
    );
    harness.get_by_role_and_label(Role::Button, "Open folder…");
    harness.get_by_role_and_label(Role::Button, "atlas");
    assert!(painted(&harness, "RECENT REPOSITORIES"));

    harness.key_press(egui::Key::Escape);
    settle(&mut harness);
    assert!(field(&harness).is_none(), "Escape closes it");

    open(&mut harness, vec![]);
    assert!(
        !painted(&harness, "RECENT REPOSITORIES"),
        "no caption without repositories"
    );
    harness.get_by_role_and_label(Role::Button, "Add").click();
    settle(&mut harness);
    assert!(field(&harness).is_none(), "the add button toggles it shut");

    open(&mut harness, vec![]);
    harness.event(egui::Event::PointerMoved(egui::pos2(900.0, 560.0)));
    harness.event(egui::Event::PointerButton {
        pos: egui::pos2(900.0, 560.0),
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    settle(&mut harness);
    assert!(field(&harness).is_none(), "a click elsewhere closes it");
}

#[test]
fn typing_keeps_one_query_in_flight_and_ignores_answers_for_older_text() {
    let (shell, _, _) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    open(&mut harness, vec![]);

    type_into_field(&mut harness, "/srv/c");
    assert_eq!(
        folder_queries(&harness.state_mut().take_commands()),
        ["/srv/c"]
    );
    type_into_field(&mut harness, "o");
    type_into_field(&mut harness, "d");
    assert!(
        folder_queries(&harness.state_mut().take_commands()).is_empty(),
        "nothing more is sent while a query is in flight"
    );

    let older = FolderListing::Matches {
        exact: None,
        folders: vec![folder("code", "/srv/code"), folder("cache", "/srv/cache")],
    };
    answer(&mut harness, "/srv/c", older);
    assert_eq!(
        folder_queries(&harness.state_mut().take_commands()),
        ["/srv/cod"],
        "the latest text is asked for once the answer lands"
    );
    // The older answer stands in meanwhile, so the list does not flash empty.
    harness.get_by_role_and_label(Role::Button, "cache");

    let current = FolderListing::Matches {
        exact: None,
        folders: vec![folder("code", "/srv/code")],
    };
    answer(&mut harness, "/srv/cod", current);
    assert!(
        harness
            .query_by_role_and_label(Role::Button, "cache")
            .is_none()
    );
    let late = FolderListing::Matches {
        exact: None,
        folders: vec![folder("stale", "/srv/stale")],
    };
    answer(&mut harness, "/srv/c", late);
    assert!(
        harness
            .query_by_role_and_label(Role::Button, "stale")
            .is_none(),
        "an answer for older text never replaces the current one"
    );
    assert!(harness.state_mut().take_commands().is_empty());
}

#[test]
fn enter_adds_the_highlighted_folder_and_a_rejection_reopens_with_the_path() {
    let (shell, _, thread) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    open(&mut harness, vec![]);
    type_into_field(&mut harness, "/example/work");
    harness.state_mut().take_commands();
    let listing = FolderListing::Matches {
        exact: None,
        folders: vec![
            folder("workbench", "/example/workbench"),
            folder("workspace", "/example/workspace"),
        ],
    };
    answer(&mut harness, "/example/work", listing);

    // Down moves to the second row, up wraps back past the first.
    harness.key_press(egui::Key::ArrowDown);
    harness.key_press(egui::Key::ArrowUp);
    harness.key_press(egui::Key::ArrowUp);
    settle(&mut harness);
    assert_eq!(field_value(&harness).as_deref(), Some("/example/work"));
    harness.key_press(egui::Key::Enter);
    settle(&mut harness);

    let commands = harness.state_mut().take_commands();
    let [(project_id, title, root)] = created(&commands).try_into().unwrap();
    assert_eq!(title, "workspace");
    assert_eq!(root, "/example/workspace");
    assert!(field(&harness).is_none(), "the popover closes at once");
    harness.get_by_label("Adding workspace");
    assert_eq!(
        harness.state().model.selected_thread.as_ref(),
        Some(&thread.id)
    );

    harness
        .state_mut()
        .apply(ClientUpdate::ProjectCreationFailed {
            project_id,
            message: "Project storage is unavailable.".into(),
        });
    settle(&mut harness);
    assert!(harness.query_by_label("Adding workspace").is_none());
    harness.get_by_label("Couldn’t add project: Project storage is unavailable.");
    assert_eq!(field_value(&harness).as_deref(), Some("/example/workspace"));
    assert!(field(&harness).unwrap().accesskit_node().is_focused());
    assert!(
        harness.state().model.errors.is_empty(),
        "the popover explains it"
    );
    assert_eq!(
        harness.state().model.selected_thread.as_ref(),
        Some(&thread.id)
    );
    harness.key_press(egui::Key::Escape);
    settle(&mut harness);
    assert!(field(&harness).is_none());
}

#[test]
fn enter_before_the_answer_acts_on_it_when_it_lands() {
    let (shell, _, _) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    open(&mut harness, vec![]);
    type_into_field(&mut harness, "/example/atlas");
    harness.state_mut().take_commands();
    harness.key_press(egui::Key::Enter);
    settle(&mut harness);
    assert!(created(&harness.state_mut().take_commands()).is_empty());

    let listing = FolderListing::Matches {
        exact: Some(folder("atlas", "/example/atlas")),
        folders: vec![folder("atlas-marketing", "/example/atlas-marketing")],
    };
    answer(&mut harness, "/example/atlas", listing);
    let commands = harness.state_mut().take_commands();
    let [(_, title, root)] = created(&commands).try_into().unwrap();
    assert_eq!((title.as_str(), root.as_str()), ("atlas", "/example/atlas"));
}

#[test]
fn tab_completes_into_the_highlighted_folder() {
    let (shell, _, _) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    open(&mut harness, vec![]);
    type_into_field(&mut harness, "/example/at");
    harness.state_mut().take_commands();
    let listing = FolderListing::Matches {
        exact: None,
        folders: vec![folder("atlas", "/example/atlas")],
    };
    answer(&mut harness, "/example/at", listing);
    assert!(painted(&harness, "las"), "the rest of the name is ghosted");

    harness.key_press(egui::Key::Tab);
    settle(&mut harness);
    assert_eq!(field_value(&harness).as_deref(), Some("/example/atlas/"));
    assert!(field(&harness).unwrap().accesskit_node().is_focused());
    assert_eq!(
        folder_queries(&harness.state_mut().take_commands()),
        ["/example/atlas/"]
    );

    // Inside the folder it names, Tab has nothing left to complete.
    let listing = FolderListing::Matches {
        exact: Some(folder("atlas", "/example/atlas")),
        folders: vec![],
    };
    answer(&mut harness, "/example/atlas/", listing);
    harness.key_press(egui::Key::Tab);
    settle(&mut harness);
    assert_eq!(field_value(&harness).as_deref(), Some("/example/atlas/"));
    assert!(harness.state_mut().take_commands().is_empty());
}

#[test]
fn a_typo_explains_itself_and_offers_the_nearest_folder() {
    let (shell, _, _) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    open(&mut harness, vec![]);
    type_into_field(&mut harness, "/srv/atlass");
    harness.state_mut().take_commands();
    let listing = FolderListing::Missing {
        nearest: Some(folder("atlas", "/srv/atlas")),
    };
    answer(&mut harness, "/srv/atlass", listing);
    harness.get_by_label("No matching folders");
    harness.key_press(egui::Key::Enter);
    settle(&mut harness);
    harness.get_by_label("No folder at /srv/atlass. Did you mean atlas?");
    assert!(created(&harness.state_mut().take_commands()).is_empty());

    harness.get_by_label("Use atlas").click();
    settle(&mut harness);
    assert_eq!(field_value(&harness).as_deref(), Some("/srv/atlas"));
    assert_eq!(
        folder_queries(&harness.state_mut().take_commands()),
        ["/srv/atlas"]
    );

    type_into_field(&mut harness, "/notes.md");
    harness.state_mut().take_commands();
    answer(
        &mut harness,
        "/srv/atlas/notes.md",
        FolderListing::NotAFolder,
    );
    harness.key_press(egui::Key::Enter);
    settle(&mut harness);
    harness.get_by_label("/srv/atlas/notes.md is a file, not a folder.");
    type_into_field(&mut harness, "x");
    assert!(
        harness
            .query_by_label("/srv/atlas/notes.md is a file, not a folder.")
            .is_none(),
        "typing clears the explanation"
    );
}

#[test]
fn a_folder_that_is_already_a_project_is_selected_not_added_twice() {
    let (shell, existing, _) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    open(&mut harness, vec![]);
    type_into_field(&mut harness, &existing.workspace_root);
    harness.state_mut().take_commands();
    let mut known = folder("meridian", &existing.workspace_root);
    known.project = true;
    let listing = FolderListing::Matches {
        exact: Some(known),
        folders: vec![],
    };
    answer(&mut harness, &existing.workspace_root, listing);
    assert!(painted(&harness, "Already added"));
    harness.key_press(egui::Key::Enter);
    settle(&mut harness);

    assert!(created(&harness.state_mut().take_commands()).is_empty());
    let model = &harness.state().model;
    assert_eq!(model.selected_project.as_ref(), Some(&existing.id));
    assert_eq!(model.selected_thread, None, "its new-thread page opens");
    assert!(painted(&harness, "Already added"), "a note says so");
}

#[test]
fn the_confirmed_project_is_selected_with_a_note() {
    let (shell, existing, _) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    open(&mut harness, vec![folder("atlas", "/srv/code/atlas")]);
    harness.get_by_role_and_label(Role::Button, "atlas").click();
    settle(&mut harness);
    let commands = harness.state_mut().take_commands();
    let [(project_id, title, root)] = created(&commands).try_into().unwrap();
    assert_eq!(
        (title.as_str(), root.as_str()),
        ("atlas", "/srv/code/atlas")
    );

    let mut added = project();
    added.id = project_id.clone();
    added.title = title;
    added.workspace_root = root;
    harness
        .state_mut()
        .apply(ClientUpdate::Projects(vec![existing, added]));
    settle(&mut harness);
    let model = &harness.state().model;
    assert_eq!(model.selected_project.as_ref(), Some(&project_id));
    assert_eq!(model.selected_thread, None);
    assert!(harness.query_by_label("Adding atlas").is_none());
    assert!(painted(&harness, "Added"));
    assert!(painted(&harness, "/srv/code/atlas"));
}

#[test]
fn losing_the_connection_drops_unconfirmed_adds_with_a_message() {
    let (shell, _, _) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    open(&mut harness, vec![folder("atlas", "/srv/code/atlas")]);
    harness.get_by_role_and_label(Role::Button, "atlas").click();
    settle(&mut harness);
    harness.get_by_label("Adding atlas");

    harness.state_mut().apply(ClientUpdate::Disconnected);
    settle(&mut harness);
    assert!(harness.query_by_label("Adding atlas").is_none());
    assert_eq!(
        harness.state().model.errors,
        ["Connection lost before the project could be confirmed."]
    );

    open_while_disconnected(&mut harness);
    harness.get_by_label("Connect to Meridian to add a project.");
}

fn open_while_disconnected(harness: &mut Harness<'_, Shell>) {
    harness.get_by_role_and_label(Role::Button, "Add").click();
    settle(harness);
    assert!(
        folder_queries(&harness.state_mut().take_commands()).is_empty(),
        "nothing is asked of a server that is not there"
    );
}

#[test]
fn the_shortcut_opens_the_folder_panel_and_adds_what_it_picks() {
    let picked = Rc::new(Cell::new(None::<PathBuf>));
    let calls = Rc::new(Cell::new(0));
    let (shell, _, _) = shell_with_thread("Existing thread");
    let (answer, count) = (picked.clone(), calls.clone());
    let shell = shell.with_folder_picker(Box::new(move || {
        count.set(count.get() + 1);
        answer.take()
    }));
    let mut harness = harness(shell);
    settle(&mut harness);

    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::O);
    settle(&mut harness);
    assert_eq!(calls.get(), 1);
    assert!(
        created(&harness.state_mut().take_commands()).is_empty(),
        "a cancelled panel adds nothing"
    );

    picked.set(Some(PathBuf::from("/srv/code/atlas")));
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::O);
    settle(&mut harness);
    let commands = harness.state_mut().take_commands();
    let [(_, title, root)] = created(&commands).try_into().unwrap();
    assert_eq!(
        (title.as_str(), root.as_str()),
        ("atlas", "/srv/code/atlas")
    );

    // The popover's first row is the same panel.
    harness.get_by_role_and_label(Role::Button, "Add").click();
    settle(&mut harness);
    picked.set(Some(PathBuf::from("/srv/code/edward")));
    harness.key_press(egui::Key::Enter);
    settle(&mut harness);
    assert_eq!(calls.get(), 3);
    assert!(field(&harness).is_none());
    let commands = harness.state_mut().take_commands();
    assert_eq!(created(&commands)[0].2, "/srv/code/edward");

    harness.state_mut().apply(ClientUpdate::Disconnected);
    harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::O);
    settle(&mut harness);
    assert_eq!(calls.get(), 3, "no panel while nothing can be added");
    assert!(
        harness
            .state()
            .model
            .errors
            .iter()
            .any(|error| error == "Connect to Meridian to add a project.")
    );
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        panic!("a dropped folder is never read")
    }
}

#[test]
fn dropped_folders_become_projects_and_dropped_files_stay_with_the_composer() {
    let source = tempfile::tempdir().unwrap();
    let atlas = source.path().join("atlas");
    let edward = source.path().join("edward");
    std::fs::create_dir_all(&atlas).unwrap();
    std::fs::create_dir_all(&edward).unwrap();
    let notes = source.path().join("notes.txt");
    std::fs::write(&notes, "notes").unwrap();
    let (shell, _, _) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    settle(&mut harness);

    harness.input_mut().hovered_files.push(egui::HoveredFile {
        path: Some(atlas.clone()),
        mime: String::new(),
    });
    settle(&mut harness);
    assert!(painted(&harness, "Drop to add project"));

    harness.input_mut().hovered_files.clear();
    harness
        .input_mut()
        .dropped_files
        .push(Arc::new(Dropped(atlas.clone())));
    harness
        .input_mut()
        .dropped_files
        .push(Arc::new(Dropped(edward.clone())));
    settle(&mut harness);
    assert!(!painted(&harness, "Drop to add project"));
    let commands = harness.state_mut().take_commands();
    let roots = created(&commands)
        .into_iter()
        .map(|(_, _, root)| PathBuf::from(root))
        .collect::<Vec<_>>();
    assert_eq!(roots, [atlas.clone(), edward]);
    harness.get_by_label("Adding atlas");
    harness.get_by_label("Adding edward");

    // A file is an attachment, as before, and a mixed drop stays one too.
    harness.input_mut().hovered_files.push(egui::HoveredFile {
        path: Some(notes.clone()),
        mime: String::new(),
    });
    settle(&mut harness);
    assert!(!painted(&harness, "Drop to add project"));
    harness.input_mut().hovered_files.clear();
    harness
        .input_mut()
        .dropped_files
        .push(Arc::new(Dropped(notes.clone())));
    settle(&mut harness);
    assert!(created(&harness.state_mut().take_commands()).is_empty());
    harness.get_by_label("Remove notes.txt");
}

#[test]
fn the_welcome_page_opens_the_panel_or_the_popover() {
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    let mut shell = Shell::default().with_folder_picker(Box::new(move || {
        count.set(count.get() + 1);
        None
    }));
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![]));
    shell.take_commands();
    let mut harness = harness(shell);
    settle(&mut harness);
    assert!(painted(&harness, "or drag a folder onto this window"));

    harness
        .get_by_role_and_label(Role::Button, "Open folder…")
        .click();
    settle(&mut harness);
    assert_eq!(calls.get(), 1);

    harness
        .get_by_role_and_label(Role::Button, "Paste a path")
        .click();
    settle(&mut harness);
    assert!(field(&harness).unwrap().accesskit_node().is_focused());
    assert_eq!(folder_queries(&harness.state_mut().take_commands()), [""]);
}

/// A window and a client connected to a real server.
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

    /// Applies server updates until the drawn window satisfies `until`.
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

    // The same folder again selects the project instead of adding another.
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

    // A typo is caught before anything is sent, with the likely folder.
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

    // The folder panel adds what it picks without another step.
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
