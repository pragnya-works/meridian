use super::support::shell_with_thread;
use super::{
    answer, created, field, field_value, folder, folder_queries, harness, open, painted, settle,
    type_into_field,
};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_server::workspace_files::folders::FolderListing;
use meridian_ui::client::ClientUpdate;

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
