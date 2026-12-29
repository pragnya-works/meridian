use super::Fixture;
use crate::client::{ClientCommand, ClientUpdate};
use crate::model::{AppModel, ThreadStatus};
use meridian_core::ids::ThreadId;

fn load_of(commands: &[ClientCommand]) -> (ThreadId, u64) {
    match commands {
        [.., ClientCommand::LoadThread { thread_id, load_id }] => (thread_id.clone(), *load_id),
        other => panic!("no thread load in {other:?}"),
    }
}

fn failed(thread_id: &ThreadId, load_id: u64) -> ClientUpdate {
    ClientUpdate::ThreadLoadFailed {
        thread_id: thread_id.clone(),
        load_id,
        message: "too broken".to_owned(),
    }
}

fn loaded(fixture: &Fixture, load_id: u64) -> ClientUpdate {
    ClientUpdate::ThreadState {
        thread_id: fixture.thread_id(),
        load_id,
        state: Box::new(fixture.state.clone()),
    }
}

#[test]
fn a_failed_load_is_shown_and_choosing_the_thread_again_retries_it() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(fixture.create("hi")));
    let (thread_id, first) = load_of(&model.select_thread(fixture.thread_id()));

    model.apply(failed(&thread_id, first + 1));
    assert_eq!(model.load_error(), None, "a stale failure is ignored");
    model.apply(failed(&thread_id, first));
    assert_eq!(model.load_error(), Some("too broken"));
    assert!(!model.is_loading_thread());

    let (_, again) = load_of(&model.select_thread(fixture.thread_id()));
    assert_ne!(again, first);
    assert_eq!(model.load_error(), None);
    model.apply(loaded(&fixture, again));
    assert!(model.thread.is_some());
    assert!(model.select_thread(fixture.thread_id()).is_empty());
}

#[test]
fn leaving_a_thread_forgets_why_it_failed() {
    let mut model = AppModel::default();
    let (thread_id, load_id) = load_of(&model.select_thread(ThreadId::new()));
    model.apply(failed(&thread_id, load_id));
    model.clear_thread_selection();
    assert_eq!(model.load_error(), None);
    assert!(model.reload_thread().is_empty());
}

#[test]
fn a_failed_reload_keeps_the_thread_and_what_arrived_meanwhile() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(fixture.create("hi")));
    let (thread_id, first) = load_of(&model.select_thread(fixture.thread_id()));
    model.apply(loaded(&fixture, first));
    let (_, reload) = load_of(&model.apply(ClientUpdate::ResyncRequired));
    model.apply(ClientUpdate::Events(fixture.assistant("while reloading")));

    model.apply(failed(&thread_id, reload));

    assert_eq!(model.load_error(), None);
    assert!(model.errors[0].contains("too broken"));
    let shown = model.thread.as_ref().unwrap();
    assert_eq!(shown.messages, fixture.state.messages);
}

#[test]
fn reconnecting_reloads_the_open_thread_and_drops_what_may_have_changed() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    assert!(model.apply(ClientUpdate::Connected).is_empty());
    model.apply(ClientUpdate::Events(fixture.create("hi")));
    let (_, first) = load_of(&model.select_thread(fixture.thread_id()));
    model.apply(loaded(&fixture, first));
    model.ensure_models("replay", None);
    assert_eq!(
        model.thread_status(&fixture.thread_id()),
        ThreadStatus::Working
    );

    model.apply(ClientUpdate::Disconnected);
    let commands = model.apply(ClientUpdate::Connected);

    let (thread_id, again) = load_of(&commands);
    assert_eq!(thread_id, fixture.thread_id());
    assert_ne!(again, first);
    assert!(model.thread.is_some(), "the old view stays until then");
    assert_eq!(model.thread_status(&thread_id), ThreadStatus::Idle);
    assert!(model.models("replay").is_none());
}
