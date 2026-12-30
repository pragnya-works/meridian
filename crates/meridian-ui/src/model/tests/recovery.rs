use super::Fixture;
use crate::client::{ClientCommand, ClientUpdate};
use crate::model::{AppModel, ThreadStatus};
use meridian_core::domain::ThreadState;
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

    let (_, retried) = load_of(&model.reload_thread());
    assert_ne!(retried, first);
    assert_eq!(model.load_error(), None);
    assert!(model.is_loading_thread());
    model.apply(failed(&thread_id, retried));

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
    assert_eq!(model.thread.as_ref(), Some(&fixture.state));

    model.apply(failed(&thread_id, reload));

    assert!(model.errors[0].contains("too broken"));
    let shown = model.thread.as_ref().unwrap();
    assert_eq!(shown.messages, fixture.state.messages);
    let (_, retried) = load_of(&model.select_thread(thread_id));
    assert_ne!(retried, reload);
}

#[test]
fn replacing_an_inflight_reload_does_not_drop_visible_events_if_the_next_load_fails() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(fixture.create("hi")));
    let (thread_id, first) = load_of(&model.select_thread(fixture.thread_id()));
    model.apply(loaded(&fixture, first));
    let (_, previous) = load_of(&model.reload_thread());
    let stale = loaded(&fixture, previous);
    model.apply(ClientUpdate::Events(
        fixture.assistant("received before resync"),
    ));
    let (_, current) = load_of(&model.apply(ClientUpdate::ResyncRequired));
    model.apply(stale);
    assert!(model.is_loading_thread());
    model.apply(failed(&thread_id, current));
    assert_eq!(model.thread.as_ref(), Some(&fixture.state));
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
    assert!(model.models("replay").is_none());
}

fn activity_of(fixture: &Fixture, load_id: u64, state: ThreadState) -> ClientUpdate {
    ClientUpdate::ThreadActivity {
        thread_id: fixture.thread_id(),
        load_id,
        state: Box::new(state),
    }
}

fn asked_about(commands: &[ClientCommand], wanted: &ThreadId) -> u64 {
    match commands {
        [.., ClientCommand::LoadActivity { thread_id, load_id }] if thread_id == wanted => *load_id,
        other => panic!("{wanted:?} was not asked about: {other:?}"),
    }
}

fn busy_in_background(fixture: &mut Fixture) -> (AppModel, u64) {
    let mut idle = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(fixture.create("go")));
    model.apply(ClientUpdate::Events(idle.create("go")));
    model.apply(ClientUpdate::Events(idle.finish()));
    model.apply(ClientUpdate::Disconnected);
    let commands = model.apply(ClientUpdate::Connected);
    assert_eq!(commands.len(), 1, "only the busy thread: {commands:?}");
    let load_id = asked_about(&commands, &fixture.thread_id());
    assert_eq!(
        model.thread_status(&fixture.thread_id()),
        ThreadStatus::Working
    );
    (model, load_id)
}

#[test]
fn an_interrupted_load_stops_waiting_and_retries_on_reconnect() {
    let mut fixture = Fixture::new();
    let mut model = AppModel::default();
    model.apply(ClientUpdate::Events(fixture.create("go")));
    let (_, first) = load_of(&model.select_thread(fixture.thread_id()));
    model.apply(ClientUpdate::Disconnected);
    assert!(!model.is_loading_thread());
    assert!(model.load_error().is_some());
    let (_, retry) = load_of(&model.apply(ClientUpdate::Connected));
    model.apply(loaded(&fixture, first));
    assert!(model.thread.is_none());
    model.apply(loaded(&fixture, retry));
    assert!(model.load_error().is_none());
    assert!(model.thread.is_some());
}

#[test]
fn failed_or_superseded_refreshes_release_their_event_buffers() {
    let mut background = Fixture::new();
    let (mut model, first) = busy_in_background(&mut background);
    let id = background.thread_id();
    let second = asked_about(&model.apply(ClientUpdate::ResyncRequired), &id);
    model.apply(failed(&id, first));
    assert_eq!(model.refreshing[&id].id, second);
    model.apply(failed(&id, second));
    assert!(model.refreshing.is_empty());
    assert_eq!(model.thread_status(&id), ThreadStatus::Working);
    assert_eq!(model.load_error(), None);
    let third = asked_about(&model.apply(ClientUpdate::ResyncRequired), &id);
    let (_, selected) = load_of(&model.select_thread(id.clone()));
    assert!(model.refreshing.is_empty());
    let running = background.state.clone();
    background.finish();
    model.apply(loaded(&background, selected));
    model.apply(activity_of(&background, third, running));
    assert_eq!(model.thread_status(&id), ThreadStatus::Idle);
}

#[test]
fn only_the_newest_answer_about_a_background_thread_counts() {
    let mut background = Fixture::new();
    let (mut model, first) = busy_in_background(&mut background);
    let thread_id = background.thread_id();
    let running = background.state.clone();
    let second = asked_about(&model.apply(ClientUpdate::ResyncRequired), &thread_id);
    assert_ne!(second, first);
    background.finish();

    model.apply(activity_of(&background, first, running.clone()));
    model.apply(activity_of(&background, second, background.state.clone()));
    assert_eq!(model.thread_status(&thread_id), ThreadStatus::Idle);

    model.apply(activity_of(&background, second, running));
    assert_eq!(
        model.thread_status(&thread_id),
        ThreadStatus::Idle,
        "an answer nobody waits for is ignored"
    );
    assert_eq!(model.apply(ClientUpdate::ResyncRequired).len(), 1);
}

#[test]
fn what_arrives_while_asking_wins_over_an_older_answer() {
    let mut background = Fixture::new();
    let (mut model, load_id) = busy_in_background(&mut background);
    let thread_id = background.thread_id();
    let running = background.state.clone();

    model.apply(ClientUpdate::Events(background.finish()));
    model.apply(activity_of(&background, load_id, running));

    assert_eq!(model.thread_status(&thread_id), ThreadStatus::Idle);
}
