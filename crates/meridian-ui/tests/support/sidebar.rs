//! The thread and project lists arrive independently at startup.
use meridian_core::ids::ThreadId;
use meridian_ui::model::AppModel;

pub fn has_thread(model: &AppModel, id: &ThreadId) -> bool {
    model
        .threads
        .iter()
        .any(|thread| &thread.id == id && model.project(&thread.project_id).is_some())
}
