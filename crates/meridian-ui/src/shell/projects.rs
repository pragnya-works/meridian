use super::Shell;
use super::view_state::{ComposerKey, CustomModelDialog};
use crate::add_project::{Added, Origin, Pick};
use crate::client::ClientCommand;
use crate::composer::TurnSettings;
use crate::deletion::ProjectDelete;
use crate::model::ConnectionState;
use crate::sidebar::SidebarAction;
use egui::{Context, Key, Modifiers};
use meridian_core::domain::{InteractionMode, RuntimeMode};
use meridian_core::ids::ProjectId;
use std::path::PathBuf;

impl Shell {
    pub(super) fn handle_sidebar(&mut self, action: SidebarAction) {
        match action {
            SidebarAction::Settings => self.open_settings(),
            SidebarAction::Search => self.open_palette(None),
            SidebarAction::NewThread(project) => self.start_draft(project),
            SidebarAction::DeleteProject(id) => {
                self.view.delete_project = Some(ProjectDelete::new(id));
            }
            SidebarAction::AddProject => {
                self.view
                    .adds
                    .toggle(Origin::Sidebar, &self.model, self.motion, &mut self.outbox)
            }
            SidebarAction::CustomModels => {
                if self.view.custom_model.is_none() {
                    let connected = self.model.connection == ConnectionState::Connected;
                    self.view.custom_model =
                        Some(CustomModelDialog::List((!connected).then(|| {
                            Err("Connect to Meridian to load saved models.".into())
                        })));
                    if connected {
                        self.outbox.push(ClientCommand::ListCustomModels);
                    }
                }
                self.view.adds.close();
                self.view.settings = None;
            }
        }
    }

    pub(super) fn accepts_project_drop(&self) -> bool {
        self.view.custom_model.is_none()
            && self.view.settings.is_none()
            && self.view.preview.is_none()
            && self.view.delete.is_none()
            && self.view.delete_project.is_none()
            && self.view.palette.is_none()
    }

    pub(super) fn project_input(&mut self, context: &Context) {
        let accept = self.accepts_project_drop();
        let dropped = self.view.adds.take_drop(context, accept);
        self.add_folders(dropped);
        if accept && context.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::O)) {
            self.browse_for_project();
        }
        self.view.adds.sidebar = None;
    }

    pub(super) fn pick_project(&mut self, pick: Pick) {
        match pick {
            Pick::Browse => self.browse_for_project(),
            Pick::Folder(path) => self.add_folders(vec![path.into()]),
        }
    }

    pub(super) fn browse_for_project(&mut self) {
        self.view.adds.close();
        if self.model.connection != ConnectionState::Connected {
            self.model
                .push_error("Connect to Meridian to add a project.".into());
        } else if let Some(path) = (self.pick_folder)() {
            self.add_folders(vec![path]);
        }
    }

    fn add_folders(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            match self.view.adds.add(&path, &self.model, &mut self.outbox) {
                Ok(Added::Sent) => {}
                Ok(Added::Existing(id)) => self.start_draft(Some(id)),
                Err(error) => self.model.push_error(error),
            }
        }
    }

    pub(super) fn start_draft(&mut self, project: Option<ProjectId>) {
        self.model.clear_thread_selection();
        if let Some(project) = project {
            self.model.select_project(project);
        }
        self.view.focus_composer = true;
    }

    pub(super) fn composer_key(&self) -> Option<ComposerKey> {
        match (&self.model.selected_thread, &self.model.selected_project) {
            (Some(thread_id), _) => Some(ComposerKey::Thread(thread_id.clone())),
            (None, Some(project_id)) => Some(ComposerKey::Draft(project_id.clone())),
            (None, None) => None,
        }
    }

    pub(super) fn default_settings(&self) -> TurnSettings {
        let provider = self
            .model
            .providers
            .iter()
            .find(|provider| provider.instance_id != "replay")
            .or_else(|| self.model.providers.first())
            .map_or_else(
                || "replay".to_owned(),
                |provider| provider.instance_id.clone(),
            );
        TurnSettings {
            provider,
            model: None,
            effort: None,
            worktree_isolation: false,
            runtime_mode: RuntimeMode::Auto,
            interaction_mode: InteractionMode::Default,
        }
    }
}
