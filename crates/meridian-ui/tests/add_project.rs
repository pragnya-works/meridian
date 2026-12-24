#[path = "add_project/desktop.rs"]
mod desktop;
#[path = "add_project/popover.rs"]
mod popover;
mod support;

use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::ids::ProjectId;
use meridian_server::workspace_files::folders::{Folder, FolderListing};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use support::{project, shell_with_thread};

fn harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size(egui::vec2(1000.0, 620.0))
        .build_ui_state(|ui, shell| shell.ui(ui), shell)
}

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
