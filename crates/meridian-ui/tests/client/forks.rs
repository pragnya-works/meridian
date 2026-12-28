use super::agents::ReplyStep;
use super::{LiveDesktop, live_desktop, next_run};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{RunStatus, ThreadState};
use meridian_core::ids::ThreadId;
use meridian_ui::model::AppModel;

fn turns(model: &AppModel, status: RunStatus) -> usize {
    let runs = model.thread.iter().flat_map(|state| &state.runs);
    runs.filter(|run| run.status == status).count()
}

impl LiveDesktop {
    fn answer(&mut self, message: &'static str, reply: &'static str) {
        let done = turns(&self.desktop.window.state().model, RunStatus::Completed);
        self.desktop.type_message(message);
        self.desktop.click("Send");
        self.finish(reply, done + 1);
    }

    fn finish(&mut self, reply: &'static str, done: usize) {
        let turn = next_run(&self.runtime, &mut self.replies);
        turn.steps.send(ReplyStep::Text(reply)).unwrap();
        turn.steps.send(ReplyStep::Finish).unwrap();
        self.desktop.wait("the turn finished", |model| {
            turns(model, RunStatus::Completed) == done
        });
    }

    fn click_first(&mut self, label: &str) {
        let button = self.desktop.window.query_all_by_label(label).next();
        button.unwrap_or_else(|| panic!("no {label}")).click();
        self.desktop.draw();
    }

    fn opened_fork(&mut self, turns: usize) -> ThreadId {
        self.desktop.wait("the branch opened", |model| {
            let thread = model
                .thread
                .as_ref()
                .and_then(|state| state.thread.as_ref());
            thread.is_some_and(|thread| {
                thread.forked_from.is_some() && Some(&thread.id) == model.selected_thread.as_ref()
            })
        });
        let model = &self.desktop.window.state().model;
        assert_eq!(model.thread.as_ref().unwrap().runs.len(), turns);
        assert!(model.errors.is_empty(), "{:?}", model.errors);
        model.selected_thread.clone().unwrap()
    }

    fn saved(&self, thread: &ThreadId) -> ThreadState {
        let load = self.orchestration.load_thread(thread.clone());
        self.runtime.block_on(load).unwrap()
    }

    fn close(self) {
        drop(self.desktop);
        self.runtime.block_on(self.server.shutdown()).unwrap();
    }
}

#[test]
fn a_reply_branches_into_a_thread_that_goes_on_and_leads_back() {
    let mut live = live_desktop();
    let alpha = live.alpha.clone();
    live.desktop.open("Alpha thread", &alpha);
    live.answer("first question", "first answer");
    live.answer("second question", "second answer");
    let original = live.saved(&alpha);

    live.click_first("Branch in new thread");
    let fork = live.opened_fork(1);
    live.desktop.window.get_by_label_contains("first answer");
    assert!(
        live.desktop
            .window
            .query_by_label_contains("second answer")
            .is_none()
    );
    let composer = live.desktop.window.get_by_role(Role::MultilineTextInput);
    assert!(composer.accesskit_node().is_focused());

    live.answer("another way", "a different answer");
    assert_eq!(live.saved(&fork).runs.len(), 2);
    assert_eq!(live.saved(&alpha), original);

    live.click_first("Branched from Alpha thread");
    live.desktop.wait("the original opened", |model| {
        model.selected_thread.as_ref() == Some(&alpha) && model.thread.is_some()
    });
    live.desktop.click("1 branch");
    live.desktop.draw();
    live.desktop.click("Open branch Alpha thread");
    live.desktop.wait("the branch opened again", |model| {
        model.selected_thread.as_ref() == Some(&fork) && model.thread.is_some()
    });
    live.close();
}

#[test]
fn a_branch_stays_readable_after_its_original_is_deleted() {
    let mut live = live_desktop();
    let alpha = live.alpha.clone();
    live.desktop.open("Alpha thread", &alpha);
    live.answer("first question", "first answer");
    live.click_first("Branch in new thread");
    let fork = live.opened_fork(1);
    live.runtime.block_on(async {
        let archive = live.orchestration.set_thread_archived(alpha.clone(), true);
        archive.await.unwrap();
        live.orchestration
            .delete_thread(alpha.clone())
            .await
            .unwrap();
    });
    live.desktop.wait("the original is gone", |model| {
        model.threads.iter().all(|thread| thread.id != alpha)
    });
    let window = &live.desktop.window;
    window.get_by_label("Branched from Alpha thread, which was deleted");
    assert!(window.query_by_role(Role::Link).is_none());
    live.answer("carry on", "still here");
    assert_eq!(live.saved(&fork).runs.len(), 2);
    live.close();
}
