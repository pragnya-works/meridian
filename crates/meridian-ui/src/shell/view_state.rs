use super::forking::Forking;
use super::launcher;
use super::rewinding::{HandedBack, Rewinding};
use super::side_panel::AgentsPanel;
use crate::add_project::ProjectAdds;
use crate::composer::{Draft, TurnSettings};
use crate::custom_models::{CustomModelForm, SavedModels};
use crate::deletion::ProjectDelete;
use crate::file_inspector::Inspector;
use crate::palette::Palette;
use crate::preview::Preview;
use crate::queue_edit::QueueEditor;
use crate::revert::RevertDialog;
use crate::settings::Settings;
use crate::terminal::Terminal;
use crate::{timeline, user_input};
use egui_commonmark::CommonMarkCache;
use meridian_core::ids::{MessageId, ProjectId, ThreadId, TurnItemId};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum ComposerKey {
    Thread(ThreadId),
    Draft(ProjectId),
}

pub(super) struct Rename {
    pub(super) thread_id: ThreadId,
    pub(super) title: String,
    pub(super) focus: bool,
}

pub(super) enum CustomModelDialog {
    List(Option<SavedModels>),
    Form(Box<CustomModelForm>),
}

#[derive(Default)]
pub struct ViewState {
    pub(super) composers: HashMap<ComposerKey, Draft>,
    pub(super) branches: HashMap<String, BranchStatus>,
    pub(super) preview: Option<Preview>,
    pub(super) pending_messages: HashMap<MessageId, PendingMessage>,
    pub(super) question_drafts: user_input::Drafts,
    pub(super) queue_edit: QueueEditor,
    pub(super) draft: Option<TurnSettings>,
    pub(super) toggled: HashSet<String>,
    pub(super) collapsed_plans: HashSet<TurnItemId>,
    pub(super) composer_rest: Option<f32>,
    pub(super) markdown: CommonMarkCache,
    pub(super) rename: Option<Rename>,
    pub(super) delete: Option<ThreadId>,
    pub(super) delete_project: Option<ProjectDelete>,
    pub(super) revert: Option<RevertDialog>,
    pub(super) focus_composer: bool,
    pub(super) forking: Option<Forking>,
    pub(super) rewinding: HashMap<ThreadId, Rewinding>,
    pub(super) handed_back: HashMap<ThreadId, HandedBack>,
    pub(crate) adds: ProjectAdds,
    pub(super) custom_model: Option<CustomModelDialog>,
    pub(super) settings: Option<Settings>,
    pub(crate) show_archived: bool,
    pub(super) palette: Option<Palette>,
    pub(super) refocus: Option<launcher::Refocus>,
    pub(super) jump_to: Option<MessageId>,
    pub(crate) collapsed_projects: HashSet<ProjectId>,
    pub(crate) inspector: Inspector,
    pub(super) agents: AgentsPanel,
    pub(super) agent_drafts: timeline::AgentDrafts,
    pub(super) terminals: HashMap<ThreadId, Terminal>,
}

pub(super) struct BranchStatus {
    pub(super) name: Option<String>,
    pub(super) refresh_at: Option<Instant>,
}

pub(super) struct PendingMessage {
    pub(super) key: ComposerKey,
    pub(super) thread_id: ThreadId,
    pub(super) draft: Draft,
}

#[derive(Clone, Copy)]
pub(super) struct TranscriptEnd {
    pub(super) viewport: f32,
    pub(super) content: f32,
    pub(super) pinned: bool,
}

pub type FolderPicker = Box<dyn Fn() -> Option<PathBuf>>;
pub type FilePicker = Box<dyn Fn() -> Vec<PathBuf>>;
