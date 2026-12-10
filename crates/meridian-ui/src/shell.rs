//! The application shell: lays out sidebar, thread view, and composer, and
//! turns user intent into client commands. It never talks to the network
//! itself, so tests can drive it with a model and inspect the commands.

use crate::appearance::{Appearance, Mode};
use crate::attachments::{ImageJobs, SelectedAttachment};
use crate::client::{ClientCommand, ClientUpdate};
use crate::composer::{self, ComposerInput, Draft, SettingChange, TurnSettings};
use crate::custom_models::{self, CustomModelForm, ListAction, SavedModels};
use crate::file_inspector::{self, Inspector};
use crate::model::{AppModel, ConnectionState, ThreadStatus};
use crate::pickers;
use crate::plan_dock;
use crate::preview::{Preview, PreviewJobs};
use crate::queue_edit::QueueEditor;
use crate::settings::Settings;
use crate::sidebar::{self, ProjectForm, SidebarAction};
use crate::terminal::{Terminal, TerminalAction};
use crate::theme;
use crate::timeline::{self, TimelineContext};
use crate::update::{self, Updates};
use crate::user_input;
use crate::widgets::{self, ButtonKind, Icon};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, Utc};
use egui::{
    Align, CentralPanel, Context, CornerRadius, Frame, Id, Key, Layout, Margin, Modifiers, Panel,
    RichText, Sense, Stroke, SystemTheme, Ui, ViewportCommand, vec2,
};
use egui_commonmark::CommonMarkCache;
use meridian_core::domain::{InteractionMode, ModelSelection, RunStatus, RuntimeMode, Thread};
use meridian_core::ids::{MessageId, ProjectId, ThreadId, TurnItemId};
use meridian_core::orchestration::{DomainEventKind, MessageInput};
pub use meridian_core::title::derive_title;
use meridian_server::terminal::{
    TerminalCloseInput, TerminalInput, TerminalOpenInput, TerminalResizeInput,
};
use meridian_server::{CreateThreadInput, UpdateThreadInput};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SIDEBAR_WIDTH: f32 = 268.0;
const HEADER_HEIGHT: f32 = 52.0;
const BRANCH_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ComposerKey {
    Thread(ThreadId),
    Draft(ProjectId),
}

struct Rename {
    thread_id: ThreadId,
    title: String,
    focus: bool,
}

enum CustomModelDialog {
    List(Option<SavedModels>),
    Form(Box<CustomModelForm>),
}

/// UI-only state that is not part of the server's model.
#[derive(Default)]
pub struct ViewState {
    composers: HashMap<ComposerKey, Draft>,
    branches: HashMap<String, BranchStatus>,
    preview: Option<Preview>,
    pending_messages: HashMap<MessageId, PendingMessage>,
    question_drafts: user_input::Drafts,
    queue_edit: QueueEditor,
    draft: Option<TurnSettings>,
    toggled: HashSet<String>,
    collapsed_plans: HashSet<TurnItemId>,
    /// Height of the composer panel's content other than the plan dock, as
    /// measured last frame.
    composer_rest: Option<f32>,
    markdown: CommonMarkCache,
    rename: Option<Rename>,
    /// The archived thread waiting for delete confirmation.
    delete: Option<ThreadId>,
    focus_composer: bool,
    pub(crate) add_project: Option<ProjectForm>,
    custom_model: Option<CustomModelDialog>,
    settings: Option<Settings>,
    pub(crate) show_archived: bool,
    pub(crate) collapsed_projects: HashSet<ProjectId>,
    pub(crate) inspector: Inspector,
    terminals: HashMap<ThreadId, Terminal>,
}

struct BranchStatus {
    name: Option<String>,
    // None while a lookup is in flight.
    refresh_at: Option<Instant>,
}

struct PendingMessage {
    key: ComposerKey,
    thread_id: ThreadId,
    draft: Draft,
}

/// How the transcript's scroll area ended its last pass.
#[derive(Clone, Copy)]
struct TranscriptEnd {
    viewport: f32,
    content: f32,
    /// Scrolled to the last line, so a new viewport keeps that line in place.
    pinned: bool,
}

pub type FolderPicker = Box<dyn Fn() -> Option<PathBuf>>;
pub type FilePicker = Box<dyn Fn() -> Vec<PathBuf>>;

pub struct Shell {
    pub model: AppModel,
    view: ViewState,
    outbox: Vec<ClientCommand>,
    styled: bool,
    top_inset: f32,
    clock: Option<DateTime<Utc>>,
    pick_folder: FolderPicker,
    pick_files: FilePicker,
    image_jobs: ImageJobs,
    preview_jobs: PreviewJobs,
    appearance: Appearance,
    updates: Updates,
    /// Set when the user changed the appearance since it was last taken.
    appearance_changed: bool,
    /// The mode the native window was last told to use.
    window_mode: Option<Mode>,
}

impl Default for Shell {
    fn default() -> Self {
        Self {
            model: AppModel::default(),
            view: ViewState::default(),
            outbox: vec![],
            styled: false,
            top_inset: 0.0,
            clock: None,
            pick_folder: Box::new(|| None),
            pick_files: Box::new(Vec::new),
            image_jobs: ImageJobs::default(),
            preview_jobs: PreviewJobs::default(),
            appearance: Appearance::default(),
            updates: Updates::new(None),
            appearance_changed: false,
            window_mode: None,
        }
    }
}

impl Shell {
    /// Leaves room for window controls drawn over the content (macOS).
    pub fn with_top_inset(mut self, inset: f32) -> Self {
        self.top_inset = inset;
        self
    }

    pub fn with_folder_picker(mut self, picker: FolderPicker) -> Self {
        self.pick_folder = picker;
        self
    }

    pub fn with_file_picker(mut self, picker: FilePicker) -> Self {
        self.pick_files = picker;
        self
    }

    pub fn with_attachment_server(mut self, url: &str, token: String) -> Self {
        self.preview_jobs = PreviewJobs::with_host(url, token);
        self
    }

    /// The updater's presentation half: identity, state, and commands.
    pub(crate) fn with_updates(mut self, updates: Updates) -> Self {
        self.updates = updates;
        self
    }

    /// Starts with the user's saved appearance.
    pub fn with_appearance(mut self, appearance: Appearance) -> Self {
        self.appearance = appearance;
        self
    }

    pub fn appearance(&self) -> &Appearance {
        &self.appearance
    }

    /// The appearance to save, once after each change the user makes.
    pub fn take_appearance(&mut self) -> Option<Appearance> {
        std::mem::take(&mut self.appearance_changed).then(|| self.appearance.clone())
    }

    /// Pins "now" so relative times and timers render deterministically.
    pub fn with_clock(mut self, now: DateTime<Utc>) -> Self {
        self.clock = Some(now);
        self
    }

    /// Offers opening files in local apps from the file inspector. Off in
    /// tests so no app launch escapes the harness.
    pub fn with_local_apps(mut self, on: bool) -> Self {
        self.view.inspector.local_apps = on;
        self
    }

    pub fn apply(&mut self, update: ClientUpdate) {
        self.view.inspector.observe(&update);
        if let ClientUpdate::WorkspaceBranch { cwd, branch } = update {
            if let Some(status) = self.view.branches.get_mut(&cwd) {
                status.name = branch;
                status.refresh_at = Some(Instant::now() + BRANCH_REFRESH_INTERVAL);
            }
            return;
        }
        self.view.question_drafts.observe(&update);
        self.view.queue_edit.observe(&update);
        match &update {
            ClientUpdate::TerminalOpened { thread_id, result } => match result {
                Ok(snapshot) => {
                    if let Some(terminal) = self.view.terminals.get_mut(thread_id) {
                        if !terminal.attach(snapshot) {
                            terminal.reattach();
                            let (rows, cols) = terminal.dimensions();
                            self.outbox
                                .push(ClientCommand::OpenTerminal(TerminalOpenInput {
                                    thread_id: thread_id.clone(),
                                    rows,
                                    cols,
                                }));
                        }
                    } else {
                        self.outbox
                            .push(ClientCommand::CloseTerminal(TerminalCloseInput {
                                thread_id: thread_id.clone(),
                            }));
                    }
                }
                Err(message) => {
                    self.view.terminals.remove(thread_id);
                    self.model.apply(ClientUpdate::Error(format!(
                        "Couldn’t open terminal: {message}"
                    )));
                }
            },
            ClientUpdate::Terminal(event) => {
                let thread_id = match event {
                    meridian_server::terminal::TerminalEvent::Output { thread_id, .. }
                    | meridian_server::terminal::TerminalEvent::Exit { thread_id, .. } => thread_id,
                };
                if let Some(terminal) = self.view.terminals.get_mut(thread_id) {
                    terminal.observe(event);
                }
            }
            ClientUpdate::TerminalSyncRequired => {
                // An exited shell has no output left to miss, and reopening it
                // would start a new one.
                for (thread_id, terminal) in &mut self.view.terminals {
                    if !terminal.running || !terminal.output_lost() {
                        continue;
                    }
                    let (rows, cols) = terminal.dimensions();
                    self.outbox
                        .push(ClientCommand::OpenTerminal(TerminalOpenInput {
                            thread_id: thread_id.clone(),
                            rows,
                            cols,
                        }));
                }
            }
            _ => {}
        }
        match &update {
            ClientUpdate::MessageSent { message_id, result } => {
                self.settle_message(message_id, result.is_ok());
            }
            ClientUpdate::Events(events) => {
                for event in events {
                    match &event.event.kind {
                        DomainEventKind::MessageUpdated { message } => {
                            self.settle_message(&message.id, true);
                        }
                        DomainEventKind::ThreadDeleted => {
                            self.forget_thread_view(&event.event.thread_id);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if matches!(update, ClientUpdate::Disconnected) {
            self.view.branches.clear();
            let mut restored = false;
            for (message_id, message) in std::mem::take(&mut self.view.pending_messages) {
                let committed =
                    self.model.thread.as_ref().is_some_and(|state| {
                        state.messages.iter().any(|saved| saved.id == message_id)
                    });
                if !committed {
                    self.restore_message_draft(message);
                    restored = true;
                }
            }
            if restored {
                self.model.apply(ClientUpdate::Error("Delivery could not be confirmed. Check the thread before resending the restored draft.".into()));
            }
        }
        if let Some(settings) = &mut self.view.settings
            && let Some(command) = settings.apply(&update)
        {
            self.outbox.push(command);
        }
        if let Some(CustomModelDialog::List(list)) = &mut self.view.custom_model {
            match &update {
                ClientUpdate::CustomModelsListed(result) => {
                    *list = Some(result.clone());
                }
                ClientUpdate::Disconnected if list.is_none() => {
                    *list = Some(Err("Disconnected before saved models could load.".into()));
                }
                ClientUpdate::Connected => {
                    // Saved models stay on screen until the reload answers.
                    if !matches!(list, Some(Ok(_))) {
                        *list = None;
                    }
                    self.outbox.push(ClientCommand::ListCustomModels);
                }
                _ => {}
            }
        }
        if let Some(CustomModelDialog::Form(form)) = &mut self.view.custom_model {
            match &update {
                ClientUpdate::CustomModelAdded(Ok(id)) => {
                    form.saved(id.clone());
                    return;
                }
                ClientUpdate::CustomModelAdded(Err(message)) => {
                    form.failed(message.clone());
                    return;
                }
                ClientUpdate::CustomModelTested(result) => {
                    form.tested(result.clone());
                    return;
                }
                ClientUpdate::CustomReasoningSaved(Ok(id)) => form.saved(id.clone()),
                ClientUpdate::CustomReasoningSaved(Err(message)) => {
                    form.failed(message.clone());
                    return;
                }
                ClientUpdate::Disconnected => form.disconnected(),
                _ => {}
            }
        }
        if let Some(form) = &mut self.view.add_project
            && let Some(pending) = &form.pending
        {
            match &update {
                ClientUpdate::ProjectCreationFailed {
                    project_id,
                    message,
                } if pending == project_id => {
                    form.pending = None;
                    form.error = Some(format!("Couldn’t add project: {message}"));
                    form.focus = true;
                    return;
                }
                ClientUpdate::Disconnected => {
                    form.pending = None;
                    form.error =
                        Some("Connection lost before the project could be confirmed.".into());
                }
                _ => {}
            }
        }
        let commands = self.model.apply(update);
        self.outbox.extend(commands);
        if let Some(id) = self
            .view
            .add_project
            .as_ref()
            .and_then(|form| form.pending.as_ref())
            && self.model.project(id).is_some()
        {
            let id = id.clone();
            self.view.add_project = None;
            self.start_draft(Some(id));
        }
    }

    /// Keeps a queued-message edit in step with the thread. Text the user
    /// typed for a message that was sent first moves into the composer.
    fn reconcile_queue_edit(&mut self) {
        let Some(unsaved) = self
            .model
            .thread
            .as_ref()
            .and_then(|state| self.view.queue_edit.reconcile(state))
        else {
            return;
        };
        self.view
            .composers
            .entry(ComposerKey::Thread(unsaved.thread_id))
            .or_default()
            .restore(Draft::from_text(unsaved.text));
        self.view.focus_composer = true;
        let commands = self.model.apply(ClientUpdate::Error(
            "The queued message was sent before your edit was saved. Your edited text is in the composer."
                .into(),
        ));
        self.outbox.extend(commands);
    }

    fn restore_message_draft(&mut self, message: PendingMessage) {
        self.view
            .composers
            .entry(message.key)
            .or_default()
            .restore(message.draft);
    }

    fn settle_message(&mut self, id: &MessageId, accepted: bool) {
        let Some(message) = self.view.pending_messages.remove(id) else {
            return;
        };
        if !accepted {
            self.restore_message_draft(message);
        } else if matches!(message.key, ComposerKey::Draft(_))
            && self.composer_key().as_ref() == Some(&message.key)
            && self
                .view
                .composers
                .get(&message.key)
                .is_none_or(Draft::is_empty)
        {
            self.outbox
                .extend(self.model.select_thread(message.thread_id));
        }
    }

    /// Drops view state that only made sense for a thread that is now deleted.
    fn forget_thread_view(&mut self, thread_id: &ThreadId) {
        self.view
            .composers
            .remove(&ComposerKey::Thread(thread_id.clone()));
        self.view
            .pending_messages
            .retain(|_, pending| &pending.thread_id != thread_id);
        self.view
            .rename
            .take_if(|rename| &rename.thread_id == thread_id);
        self.view.delete.take_if(|id| id == thread_id);
        // The server ends a deleted thread's shell itself.
        self.view.terminals.remove(thread_id);
    }

    fn composer_sending(&self, key: &ComposerKey) -> bool {
        self.view
            .pending_messages
            .values()
            .any(|pending| &pending.key == key)
    }

    fn accepts_file_drop(&self) -> bool {
        self.view.custom_model.is_none()
            && self.view.settings.is_none()
            && self.view.add_project.is_none()
            && self.view.preview.is_none()
            && self.view.delete.is_none()
    }

    pub fn take_commands(&mut self) -> Vec<ClientCommand> {
        std::mem::take(&mut self.outbox)
    }

    /// Folds the updater worker's latest state into the banner and the
    /// settings page.
    pub fn apply_update(&mut self, state: meridian_update::state::UpdateState) {
        self.updates.apply(state);
    }

    pub fn take_update_commands(&mut self) -> Vec<meridian_update::state::UpdaterCommand> {
        self.updates.take_commands()
    }

    /// The update is staged in place and the relaunch helper is armed; the
    /// app should close now so the helper can reopen it.
    pub fn restart_for_update(&self) -> bool {
        self.updates.restart_for_update()
    }

    pub fn composer_text(&self) -> Option<&str> {
        self.view
            .composers
            .get(&self.composer_key()?)
            .map(|draft| draft.text.as_str())
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let areas = widgets::AreaSizes::capture(ui.ctx());
        self.draw(ui);
        areas.settle(ui.ctx());
    }

    fn draw(&mut self, ui: &mut Ui) {
        let context = ui.ctx().clone();
        if !self.styled {
            theme::install(&context);
            self.apply_theme(ui);
            egui_extras::install_image_loaders(&context);
            self.styled = true;
            context.request_discard("fonts become active on the next pass");
            return;
        }
        self.apply_theme(ui);
        let now = self.clock.unwrap_or_else(Utc::now);
        if self.view.preview.is_none()
            && context.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::N))
        {
            self.start_draft(self.model.selected_project.clone());
        }
        if context.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Comma)) {
            self.open_settings();
        }

        let mut action = None;
        Panel::left("sidebar")
            .exact_size(SIDEBAR_WIDTH)
            .resizable(false)
            .frame(Frame::new().fill(theme::sidebar()).inner_margin(Margin {
                left: 8,
                right: 8,
                top: 0,
                bottom: 8,
            }))
            .show(ui, |ui| {
                action = sidebar::show(
                    ui,
                    &mut self.model,
                    &mut self.view,
                    &mut self.outbox,
                    now,
                    self.top_inset,
                );
            });
        if let Some(action) = action {
            self.handle_sidebar(action);
        }

        CentralPanel::default()
            .frame(Frame::new().fill(theme::bg()))
            .show(ui, |ui| self.main(ui, now));
        let connected = self.model.connection == ConnectionState::Connected;
        match self.view.custom_model.as_mut() {
            Some(CustomModelDialog::Form(form)) => {
                let result = form.show(&context, connected);
                if result.close {
                    self.view.custom_model = None;
                }
                self.outbox.extend(result.submit);
            }
            Some(CustomModelDialog::List(list)) => {
                if let Some(action) = custom_models::show_list(&context, list.as_ref(), connected) {
                    self.view.custom_model = match action {
                        ListAction::Close => None,
                        ListAction::Add => Some(CustomModelDialog::Form(Box::default())),
                        ListAction::Edit(model) => Some(CustomModelDialog::Form(Box::new(
                            CustomModelForm::edit(model),
                        ))),
                    };
                    context.request_repaint();
                }
            }
            None => {}
        }
        if let Some(settings) = self.view.settings.as_mut() {
            let mode = self.appearance.effective_mode(context.system_theme());
            let outcome = settings.show(
                &context,
                &mut self.appearance,
                mode,
                connected,
                &mut self.updates,
            );
            self.outbox.extend(outcome.commands);
            self.appearance_changed |= outcome.changed;
            if outcome.close {
                self.view.settings = None;
            }
            if outcome.changed || outcome.close {
                context.request_repaint();
            }
        }
        if self
            .view
            .preview
            .as_mut()
            .is_some_and(|preview| preview.show(&context, &self.preview_jobs))
        {
            self.view.preview = None;
            context.request_repaint();
        }
        self.delete_dialog(&context);
        self.toasts(&context);

        // File links in replies open in the inspector instead of a browser;
        // web links pass through untouched.
        let mut file_link = None;
        context.output_mut(|output| {
            output.commands.retain(|command| {
                if let egui::OutputCommand::OpenUrl(open) = command
                    && let Some(selection) = file_inspector::file_link(&open.url)
                    && file_link.is_none()
                {
                    file_link = Some(selection);
                    return false;
                }
                true
            });
        });
        if let Some(selection) = file_link
            && let Some(thread_id) = self.model.selected_thread.clone()
        {
            let root = self.thread_summary(&thread_id).and_then(|thread| {
                thread.worktree_path.clone().or_else(|| {
                    self.model
                        .project(&thread.project_id)
                        .map(|project| project.workspace_root.clone())
                })
            });
            self.view.inspector.open(
                &thread_id,
                root.as_deref().map(std::path::Path::new),
                selection,
            );
            context.request_repaint();
        }
        self.view
            .inspector
            .follow_thread(self.model.selected_thread.as_ref());

        let animating = self.model.thread.as_ref().is_some_and(|state| {
            state.active_run().is_some_and(|run| {
                run.status != RunStatus::Queued
                    || !state
                        .thread
                        .as_ref()
                        .is_some_and(|thread| thread.queue_paused)
            })
        }) || self.model.threads.iter().any(|thread| {
            !thread.queue_paused && self.model.thread_status(&thread.id) != ThreadStatus::Idle
        });
        if animating {
            context.request_repaint_after(Duration::from_millis(66));
        }
    }

    /// Paints this pass with the user's theme, or with the draft while a
    /// theme is being edited, and keeps the window chrome in step.
    fn apply_theme(&mut self, ui: &mut Ui) {
        let context = ui.ctx().clone();
        let palette = self
            .view
            .settings
            .as_ref()
            .and_then(Settings::preview)
            .unwrap_or_else(|| {
                let mode = self.appearance.effective_mode(context.system_theme());
                self.appearance.theme_for(mode).palette(mode)
            });
        if palette != theme::palette() || context.theme() != palette.mode() {
            theme::apply(&context, &palette);
            // The pass started with the old style; panels inherit this one.
            ui.set_style(context.global_style());
        }
        if self.window_mode != Some(self.appearance.mode) {
            self.window_mode = Some(self.appearance.mode);
            context.send_viewport_cmd(ViewportCommand::SetTheme(match self.appearance.mode {
                Mode::System => SystemTheme::SystemDefault,
                Mode::Light => SystemTheme::Light,
                Mode::Dark => SystemTheme::Dark,
            }));
        }
    }

    fn open_settings(&mut self) {
        self.open_settings_dialog(Settings::default());
    }

    fn open_agent_settings(&mut self) {
        self.open_settings_dialog(Settings::agents());
    }

    fn open_settings_dialog(&mut self, settings: Settings) {
        if self.view.settings.is_none() && self.view.preview.is_none() {
            self.view.settings = Some(settings);
            self.view.custom_model = None;
            self.view.add_project = None;
        }
    }

    fn handle_sidebar(&mut self, action: SidebarAction) {
        match action {
            SidebarAction::Settings => self.open_settings(),
            SidebarAction::NewThread(project) => self.start_draft(project),
            SidebarAction::AddProject => self.add_project(),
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
                self.view.add_project = None;
                self.view.settings = None;
            }
            SidebarAction::BrowseForProject => {
                if let Some(form) = &mut self.view.add_project {
                    if let Some(path) = (self.pick_folder)() {
                        if let Some(path) = path.to_str() {
                            form.path = path.to_owned();
                            form.error = None;
                        } else {
                            form.error =
                                Some("This folder path contains unsupported characters.".into());
                        }
                    }
                    form.focus = true;
                }
            }
        }
    }

    fn start_draft(&mut self, project: Option<ProjectId>) {
        self.model.clear_thread_selection();
        if let Some(project) = project {
            self.model.select_project(project);
        }
        self.view.focus_composer = true;
    }

    fn add_project(&mut self) {
        let Some(form) = &mut self.view.add_project else {
            return;
        };
        let path = form.path.trim();
        if path.is_empty()
            || form.pending.is_some()
            || self.model.connection != ConnectionState::Connected
        {
            return;
        }
        let path = expand_home(path);
        let title = std::path::Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| path.clone());
        let project_id = ProjectId::new();
        form.pending = Some(project_id.clone());
        self.outbox.push(ClientCommand::CreateProject {
            project_id,
            title,
            workspace_root: path,
        });
    }

    fn composer_key(&self) -> Option<ComposerKey> {
        match (&self.model.selected_thread, &self.model.selected_project) {
            (Some(thread_id), _) => Some(ComposerKey::Thread(thread_id.clone())),
            (None, Some(project_id)) => Some(ComposerKey::Draft(project_id.clone())),
            (None, None) => None,
        }
    }

    fn default_settings(&self) -> TurnSettings {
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

    fn main(&mut self, ui: &mut Ui, now: DateTime<Utc>) {
        if self.model.connection == ConnectionState::Disconnected {
            banner(ui);
        }
        self.update_banner(ui);
        if let Some(thread_id) = self.model.selected_thread.clone() {
            self.thread_view(ui, thread_id, now);
        } else if self.model.projects.is_empty() {
            if self.model.connection == ConnectionState::Connected {
                self.welcome(ui);
            } else {
                ui.centered_and_justified(|ui| {
                    widgets::spinner(ui, 18.0, theme::text_faint());
                });
            }
        } else {
            self.draft_view(ui);
        }
    }

    fn thread_summary(&self, thread_id: &ThreadId) -> Option<Thread> {
        self.model
            .threads
            .iter()
            .find(|thread| &thread.id == thread_id)
            .cloned()
            .or_else(|| {
                self.model
                    .thread
                    .as_ref()
                    .and_then(|state| state.thread.clone())
            })
    }

    fn thread_view(&mut self, ui: &mut Ui, thread_id: ThreadId, now: DateTime<Utc>) {
        let summary = self.thread_summary(&thread_id);
        ui.push_id(&thread_id, |ui| {
            self.thread_panels(ui, &thread_id, summary.as_ref(), now)
        });
    }

    fn open_terminal(&mut self, thread_id: &ThreadId) {
        self.view
            .terminals
            .insert(thread_id.clone(), Terminal::new());
        self.view.inspector.close();
        self.outbox
            .push(ClientCommand::OpenTerminal(TerminalOpenInput {
                thread_id: thread_id.clone(),
                rows: 24,
                cols: 80,
            }));
    }

    fn close_terminal(&mut self, thread_id: &ThreadId) {
        if self.view.terminals.remove(thread_id).is_some() {
            self.outbox
                .push(ClientCommand::CloseTerminal(TerminalCloseInput {
                    thread_id: thread_id.clone(),
                }));
        }
    }

    /// Whether the thread's terminal is the panel on screen. Changed files
    /// share the right sidebar and cover a terminal without ending it.
    fn terminal_visible(&self, thread_id: &ThreadId) -> bool {
        self.view.terminals.contains_key(thread_id) && !self.view.inspector.is_open(thread_id)
    }

    fn toggle_terminal(&mut self, thread_id: &ThreadId) {
        if self.terminal_visible(thread_id) {
            self.close_terminal(thread_id);
        } else if self.view.terminals.contains_key(thread_id) {
            self.view.inspector.close();
        } else {
            self.open_terminal(thread_id);
        }
    }

    fn terminal_actions(&mut self, thread_id: &ThreadId, actions: Vec<TerminalAction>) {
        for action in actions {
            match action {
                TerminalAction::Input(bytes) => {
                    self.outbox
                        .push(ClientCommand::TerminalInput(TerminalInput {
                            thread_id: thread_id.clone(),
                            data: BASE64.encode(bytes),
                        }));
                }
                TerminalAction::Resize { rows, cols } => {
                    self.outbox
                        .push(ClientCommand::ResizeTerminal(TerminalResizeInput {
                            thread_id: thread_id.clone(),
                            rows,
                            cols,
                        }));
                }
                TerminalAction::Close => {
                    self.close_terminal(thread_id);
                }
            }
        }
    }

    fn thread_panels(
        &mut self,
        ui: &mut Ui,
        thread_id: &ThreadId,
        summary: Option<&Thread>,
        now: DateTime<Utc>,
    ) {
        let question_pending = self.model.thread.as_ref().is_some_and(|state| {
            state
                .runtime_requests
                .iter()
                .any(crate::user_input::is_pending)
        });
        let compact_composer = question_pending && ui.ctx().content_rect().height() < 660.0;
        Panel::top("thread-header")
            .exact_size(HEADER_HEIGHT)
            // `header` paints its own hairline; egui's would double it.
            .show_separator_line(false)
            .frame(Frame::new())
            .show(ui, |ui| self.header(ui, summary, now));

        let dock =
            self.model.thread.as_ref().and_then(|state| {
                plan_dock::dock(ui.ctx(), state, now, &self.view.collapsed_plans)
            });
        let dock_height = dock.as_ref().map_or(0.0, plan_dock::Dock::height);
        // The column supplies the side gutter, as it does for the transcript.
        let composer_frame = Frame::new().inner_margin(Margin {
            left: 0,
            right: 0,
            top: 8,
            bottom: 14,
        });
        let mut composer_panel = Panel::bottom("thread-composer")
            .show_separator_line(false)
            .frame(composer_frame);
        // A bottom panel is placed from last frame's height, so a growing
        // dock would push the composer down for a frame. Its height is known
        // before drawing, so the panel is sized from it directly. Everything
        // else is measured as it is drawn, and a pass that measures a new
        // height is laid out again before it is painted.
        let placed_rest = self.view.composer_rest;
        if let Some(rest) = placed_rest {
            composer_panel = composer_panel
                .exact_size(rest + dock_height + composer_frame.total_margin().sum().y);
        }
        composer_panel.show(ui, |ui| {
            let Some(thread) = summary else { return };
            let Some(state) = self.model.thread.as_ref() else {
                return;
            };
            let settings = TurnSettings {
                provider: thread.model_selection.provider_instance_id.clone(),
                model: thread.model_selection.model.clone(),
                effort: thread
                    .model_selection
                    .options
                    .get("effort")
                    .and_then(|value| value.as_str().map(str::to_owned)),
                worktree_isolation: thread.worktree_isolation,
                runtime_mode: thread.runtime_mode.clone(),
                interaction_mode: thread.interaction_mode.clone(),
            };
            // The loaded state, not the thread list: it folds events in
            // commit order, so a late list response cannot roll it back.
            let context_usage = state
                .thread
                .as_ref()
                .and_then(|thread| thread.context_usage);
            let active = state.active_run();
            let active_run = active.map(|run| run.id.clone());
            let can_submit = self.model.connection == ConnectionState::Connected;
            let can_stop = can_submit
                && active.is_some_and(|run| {
                    matches!(
                        run.status,
                        RunStatus::Preparing
                            | RunStatus::Starting
                            | RunStatus::Running
                            | RunStatus::Waiting
                    )
                });
            let can_steer = can_submit
                && active.is_some_and(|run| run.status == RunStatus::Running)
                && self
                    .model
                    .provider(&settings.provider)
                    .is_some_and(|provider| provider.capabilities.steer);
            let empty = state.turn_items.is_empty();
            let provider_name = self
                .model
                .provider(&settings.provider)
                .map_or(settings.provider.clone(), |provider| {
                    provider.display_name.clone()
                });
            let hint = if empty {
                format!("Ask {provider_name} to build, fix, or explain…")
            } else {
                "Send a follow-up…".to_owned()
            };
            let cwd = thread.worktree_path.clone().or_else(|| {
                self.model
                    .project(&thread.project_id)
                    .map(|project| project.workspace_root.clone())
            });
            let focus = std::mem::take(&mut self.view.focus_composer);
            let key = ComposerKey::Thread(thread_id.clone());
            self.reconcile_queue_edit();
            let mut draft = self.view.composers.remove(&key).unwrap_or_default();
            let sending = self.composer_sending(&key);
            let accept_drop = self.accepts_file_drop() && thread.archived_at.is_none();
            let branch =
                self.workspace_branch(ui, &thread.project_id, Some(thread_id), cwd.as_deref());
            let column_top = ui.cursor().top();
            let output = column(ui, theme::COLUMN_WIDTH, |ui| {
                if let Some(state) = self.model.thread.as_ref() {
                    if let Some(preview) = composer::show_queue(
                        ui,
                        state,
                        active_run.as_ref().filter(|_| can_steer),
                        &mut self.view.queue_edit,
                        can_submit,
                        &mut self.outbox,
                    ) {
                        self.view.preview = Some(preview);
                    }
                    if let Some(command) = self.view.question_drafts.show(ui, state, can_submit) {
                        self.outbox.push(command);
                    }
                }
                if let Some(dock) = &dock {
                    dock.show(ui, &mut self.view.collapsed_plans);
                }
                composer::show(
                    ui,
                    &mut self.model,
                    ComposerInput {
                        draft: &mut draft,
                        pick_files: &*self.pick_files,
                        image_jobs: &self.image_jobs,
                        preview_jobs: &self.preview_jobs,
                        accept_drop,
                        sending,
                        settings: &settings,
                        busy: active_run.is_some(),
                        can_submit,
                        can_stop,
                        can_steer,
                        worktree_prepared: thread.worktree_path.is_some(),
                        cwd: cwd.clone(),
                        branch: branch.as_deref(),
                        request_focus: focus,
                        hint: &hint,
                        compact: compact_composer,
                        context_usage,
                    },
                    &mut self.outbox,
                )
            });
            let rest = ui.cursor().top() - column_top - ui.spacing().item_spacing.y - dock_height;
            if placed_rest.is_none_or(|placed| (placed - rest).abs() > 0.5) {
                widgets::redo_pass(ui.ctx(), "the composer panel changed height");
            }
            self.view.composer_rest = Some(rest);
            self.view.composers.insert(key.clone(), draft);
            if let Some(preview) = output.preview {
                self.view.preview = Some(preview);
            }
            if let Some(change) = output.change {
                self.outbox
                    .push(ClientCommand::UpdateThread(Box::new(update_for(
                        thread, change,
                    ))));
            }
            if let Some(draft) = output.submit {
                let message_id = MessageId::new();
                let text = draft.text.clone();
                let files = draft.files.clone();
                self.view.pending_messages.insert(
                    message_id.clone(),
                    PendingMessage {
                        key,
                        thread_id: thread_id.clone(),
                        draft,
                    },
                );
                let command = if output.steer
                    && let Some(target_run_id) = active_run.clone()
                {
                    ClientCommand::SteerMessage {
                        thread_id: thread_id.clone(),
                        target_run_id,
                        message_id,
                        text,
                        files,
                    }
                } else {
                    ClientCommand::SendMessage {
                        thread_id: thread_id.clone(),
                        message_id,
                        text,
                        files,
                    }
                };
                self.outbox.push(command);
            }
            if output.stop
                && let Some(run_id) = active_run
            {
                self.outbox.push(ClientCommand::InterruptRun {
                    thread_id: thread_id.clone(),
                    run_id,
                });
            }
        });

        if self.terminal_visible(thread_id) {
            let screen = ui.ctx().content_rect().width();
            let max = (screen * 0.5).round().max(280.0);
            let default = (screen * 0.42).round().clamp(280.0, max.min(560.0));
            Panel::right("file-inspector")
                .resizable(true)
                .default_size(default)
                .size_range(280.0..=max)
                .frame(Frame::new().fill(theme::bg()))
                .show(ui, |ui| {
                    let connected = self.model.connection == ConnectionState::Connected;
                    let Some(terminal) = self.view.terminals.get_mut(thread_id) else {
                        return;
                    };
                    let actions = terminal.show(ui, connected);
                    self.terminal_actions(thread_id, actions);
                });
        }

        let root = summary.and_then(|thread| {
            thread.worktree_path.clone().or_else(|| {
                self.model
                    .project(&thread.project_id)
                    .map(|project| project.workspace_root.clone())
            })
        });
        if self.view.inspector.is_open(thread_id) {
            // The panel stretches by dragging its left edge, up to half the
            // window; widths stay on whole points so hairlines do not blur.
            let screen = ui.ctx().content_rect().width();
            let max = (screen * 0.5).round().max(280.0);
            let default = (screen * 0.42).round().clamp(280.0, max.min(560.0));
            Panel::right("file-inspector")
                .resizable(true)
                .default_size(default)
                .size_range(280.0..=max)
                .frame(Frame::new().fill(theme::bg()))
                .show(ui, |ui| {
                    let connected = self.model.connection == ConnectionState::Connected;
                    self.view.inspector.show(
                        ui,
                        self.model.thread.as_ref(),
                        root.as_deref().map(std::path::Path::new),
                        connected,
                        &mut self.outbox,
                    );
                });
        }

        CentralPanel::default().frame(Frame::new()).show(ui, |ui| {
            let Some(state) = self.model.thread.as_ref() else {
                ui.centered_and_justified(|ui| {
                    widgets::spinner(ui, 18.0, theme::text_faint());
                });
                return;
            };
            if state.turn_items.is_empty() && state.runtime_requests.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new("Send a message to start")
                            .font(theme::body(13.0))
                            .color(theme::text_faint()),
                    );
                });
                return;
            }
            let transcript_padding = if compact_composer { 10.0 } else { 24.0 };
            let mut file_selection = None;
            // egui keeps a scroll area on its end only after it has drawn at
            // the old offset, so the composer growing or shrinking would show
            // the transcript cut off or floating for a frame. Pinning it from
            // the new viewport keeps its last line in place.
            let end_id = Id::unique(("timeline-end", thread_id));
            let viewport_height = ui.available_height();
            let mut transcript = egui::ScrollArea::vertical()
                .id_salt(("timeline", thread_id.to_string()))
                .stick_to_bottom(true)
                // Exactly the room it is given, so the viewport it reports is
                // the one measured here even in a very short window.
                .min_scrolled_height(0.0)
                .auto_shrink([false, false]);
            let pin = ui
                .data(|data| data.get_temp::<TranscriptEnd>(end_id))
                .filter(|end| end.pinned && (end.viewport - viewport_height).abs() > 0.5);
            if let Some(end) = pin {
                transcript =
                    transcript.vertical_scroll_offset((end.content - viewport_height).max(0.0));
            }
            let scrolled = ui
                .scope(|ui| {
                    if pin.is_some() {
                        // egui bounds the offset by last pass's viewport, so a
                        // shorter one would read the pinned offset as overscroll
                        // and spring it back.
                        ui.spacing_mut().scroll.kinetic.rubber_band = false;
                    }
                    transcript.show(ui, |ui| {
                        ui.add_space(transcript_padding);
                        column(ui, theme::COLUMN_WIDTH, |ui| {
                            let mut cx = TimelineContext {
                                toggled: &mut self.view.toggled,
                                markdown: &mut self.view.markdown,
                                commands: &mut self.outbox,
                                preview: &mut self.view.preview,
                                preview_jobs: &self.preview_jobs,
                                file_selection: &mut file_selection,
                                now,
                            };
                            timeline::show(ui, state, &mut cx);
                        });
                        ui.add_space(transcript_padding);
                    })
                })
                .inner;
            let end = TranscriptEnd {
                viewport: scrolled.inner_rect.height(),
                content: scrolled.content_size.y,
                pinned: scrolled.state.clamped_offset().y
                    >= scrolled.content_size.y - scrolled.inner_rect.height() - 0.5,
            };
            ui.data_mut(|data| data.insert_temp(end_id, end));
            let viewport = ui.max_rect();
            fade(ui, viewport.with_max_y(viewport.top() + 16.0), true);
            fade(ui, viewport.with_min_y(viewport.bottom() - 24.0), false);
            if let Some(selection) = file_selection {
                self.view.inspector.open(
                    thread_id,
                    root.as_deref().map(std::path::Path::new),
                    selection,
                );
                ui.ctx().request_repaint();
            }
        });
    }

    fn header(&mut self, ui: &mut Ui, thread: Option<&Thread>, now: DateTime<Utc>) {
        let rect = ui.max_rect();
        drag_area(ui, rect, "header-drag");
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            Stroke::new(1.0_f32, theme::border()),
        );
        let Some(thread) = thread else { return };
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(vec2(20.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let menu = widgets::icon_button(ui, Icon::Dots, 28.0, "Thread actions");
                    let terminal_open = self.terminal_visible(&thread.id);
                    let terminal = widgets::icon_button_with(
                        ui,
                        Icon::Terminal,
                        28.0,
                        terminal_open,
                        "Terminal",
                        Some("Terminal"),
                    );
                    if terminal.clicked() {
                        self.toggle_terminal(&thread.id);
                        ui.ctx().request_repaint();
                    }
                    let files_open = self.view.inspector.is_open(&thread.id);
                    let files = widgets::icon_button_with(
                        ui,
                        Icon::File,
                        28.0,
                        files_open,
                        "Changed files",
                        Some("Changed files"),
                    );
                    if files.clicked() {
                        if files_open {
                            self.view.inspector.close();
                        } else {
                            self.view.inspector.open_changes(&thread.id);
                        }
                        ui.ctx().request_repaint();
                    }
                    pickers::popover(&menu)
                        .width(200.0)
                        .align(egui::RectAlign::BOTTOM_END)
                        .show(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            if widgets::menu_item(
                                ui,
                                Some(Icon::Pencil),
                                "Rename thread",
                                theme::text(),
                            )
                            .clicked()
                            {
                                self.view.rename = Some(Rename {
                                    thread_id: thread.id.clone(),
                                    title: thread.title.clone(),
                                    focus: true,
                                });
                                ui.close();
                            }
                            let archived = thread.archived_at.is_some();
                            let (icon, label) = if archived {
                                (Icon::Undo, "Unarchive thread")
                            } else {
                                (Icon::Archive, "Archive thread")
                            };
                            if widgets::menu_item(ui, Some(icon), label, theme::text()).clicked() {
                                self.outbox.push(ClientCommand::SetArchived {
                                    thread_id: thread.id.clone(),
                                    archived: !archived,
                                });
                                ui.close();
                            }
                            if archived
                                && widgets::menu_item(
                                    ui,
                                    Some(Icon::Trash),
                                    "Delete thread…",
                                    theme::danger(),
                                )
                                .clicked()
                            {
                                self.view.delete = Some(thread.id.clone());
                                ui.close();
                            }
                        });
                    self.header_badges(ui, thread, now);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        self.header_title(ui, thread);
                    });
                });
            },
        );
    }

    fn header_badges(&self, ui: &mut Ui, thread: &Thread, now: DateTime<Utc>) {
        let id = &thread.model_selection.provider_instance_id;
        let provider = self
            .model
            .provider(id)
            .map_or(id.as_str(), |provider| provider.display_name.as_str());
        ui.add_space(4.0);
        let (mark, response) =
            ui.allocate_exact_size(egui::Vec2::splat(widgets::ICON_INLINE), Sense::hover());
        pickers::provider_mark(id).paint(ui, mark, theme::text_faint());
        response.on_hover_text(format!("Runs on {provider}"));
        if let Some(notice) = sidebar::deletion_notice(thread, now) {
            ui.add_space(8.0);
            widgets::pill(ui, "Archived", theme::text_muted(), theme::surface_hover())
                .on_hover_text(notice);
        }
    }

    fn header_title(&mut self, ui: &mut Ui, thread: &Thread) {
        if let Some(rename) = self
            .view
            .rename
            .as_mut()
            .filter(|rename| rename.thread_id == thread.id)
        {
            let response = ui.add(
                egui::TextEdit::singleline(&mut rename.title)
                    .font(theme::medium(14.0))
                    .desired_width(ui.available_width().min(340.0)),
            );
            if rename.focus {
                response.request_focus();
                rename.focus = false;
            }
            let cancel = ui.input(|input| input.key_pressed(Key::Escape));
            if cancel {
                self.view.rename = None;
            } else if response.lost_focus() {
                let title = rename.title.trim().to_owned();
                if !title.is_empty() && title != thread.title {
                    self.outbox
                        .push(ClientCommand::UpdateThread(Box::new(UpdateThreadInput {
                            thread_id: thread.id.clone(),
                            title: Some(title),
                            model_selection: None,
                            runtime_mode: None,
                            interaction_mode: None,
                            worktree_isolation: None,
                        })));
                }
                self.view.rename = None;
            }
        } else {
            let title = ui
                .add(
                    egui::Label::new(
                        RichText::new(&thread.title)
                            .font(theme::medium(14.0))
                            .color(theme::text_strong()),
                    )
                    .truncate()
                    .sense(Sense::click()),
                )
                .on_hover_text("Double-click to rename");
            if title.double_clicked() {
                self.view.rename = Some(Rename {
                    thread_id: thread.id.clone(),
                    title: thread.title.clone(),
                    focus: true,
                });
            }
        }
    }

    /// The branch checked out in `cwd`, refreshed in the background.
    fn workspace_branch(
        &mut self,
        ui: &Ui,
        project_id: &ProjectId,
        thread_id: Option<&ThreadId>,
        cwd: Option<&str>,
    ) -> Option<String> {
        cwd.filter(|_| self.model.connection == ConnectionState::Connected)
            .and_then(|cwd| {
                let now = Instant::now();
                let status = self
                    .view
                    .branches
                    .entry(cwd.to_owned())
                    .or_insert(BranchStatus {
                        name: None,
                        refresh_at: Some(now),
                    });
                if let Some(refresh_at) = status.refresh_at {
                    if refresh_at > now {
                        ui.ctx().request_repaint_after(refresh_at - now);
                    } else {
                        status.refresh_at = None;
                        self.outbox.push(ClientCommand::LoadWorkspaceBranch {
                            project_id: project_id.clone(),
                            thread_id: thread_id.cloned(),
                            cwd: cwd.to_owned(),
                        });
                    }
                }
                status.name.clone()
            })
    }

    fn draft_view(&mut self, ui: &mut Ui) {
        let top = self.top_inset;
        drag_area(
            ui,
            egui::Rect::from_min_size(ui.max_rect().min, vec2(ui.available_width(), top.max(28.0))),
            "draft-drag",
        );
        let Some(project) = self.model.selected_project().cloned() else {
            return;
        };
        let mut settings = self
            .view
            .draft
            .clone()
            .unwrap_or_else(|| self.default_settings());
        let key = ComposerKey::Draft(project.id.clone());
        let mut draft = self.view.composers.remove(&key).unwrap_or_default();
        let sending = self.composer_sending(&key);
        let accept_drop = self.accepts_file_drop();
        let focus = std::mem::take(&mut self.view.focus_composer);
        let branch = self.workspace_branch(ui, &project.id, None, Some(&project.workspace_root));
        ui.add_space((ui.available_height() * 0.26).max(40.0));
        let output = column(ui, theme::COLUMN_WIDTH, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("What should we build?")
                        .font(theme::medium(24.0))
                        .color(theme::text_strong()),
                );
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(8.0);
                ui.spacing_mut().item_spacing.x = 6.0;
                widgets::icon(ui, Icon::Folder, widgets::ICON_INLINE, theme::text_faint());
                widgets::truncated(
                    ui,
                    RichText::new(&project.title)
                        .font(theme::medium(13.0))
                        .color(theme::text_muted()),
                )
                .on_hover_text(&project.title);
                widgets::path_label(
                    ui,
                    &project.workspace_root,
                    theme::mono(12.0),
                    theme::text_faint(),
                );
            });
            ui.add_space(20.0);
            let provider_name = self
                .model
                .provider(&settings.provider)
                .map_or(settings.provider.clone(), |provider| {
                    provider.display_name.clone()
                });
            let hint = format!("Ask {provider_name} to build, fix, or explain…");
            let can_submit = self.model.connection == ConnectionState::Connected;
            composer::show(
                ui,
                &mut self.model,
                ComposerInput {
                    draft: &mut draft,
                    pick_files: &*self.pick_files,
                    image_jobs: &self.image_jobs,
                    preview_jobs: &self.preview_jobs,
                    accept_drop,
                    sending,
                    settings: &settings,
                    busy: false,
                    can_submit,
                    can_stop: false,
                    can_steer: false,
                    worktree_prepared: false,
                    cwd: Some(project.workspace_root.clone()),
                    branch: branch.as_deref(),
                    request_focus: focus,
                    hint: &hint,
                    compact: false,
                    context_usage: None,
                },
                &mut self.outbox,
            )
        });
        self.view.composers.insert(key.clone(), draft);
        if let Some(preview) = output.preview {
            self.view.preview = Some(preview);
        }
        if let Some(change) = output.change {
            match change {
                SettingChange::Provider(provider) => {
                    settings.provider = provider;
                    settings.model = None;
                    settings.effort = None;
                }
                SettingChange::Model(model) => {
                    settings.model = model;
                    settings.effort = None;
                }
                SettingChange::Effort(effort) => settings.effort = effort,
                SettingChange::WorktreeIsolation(isolate) => settings.worktree_isolation = isolate,
                SettingChange::RuntimeMode(mode) => settings.runtime_mode = mode,
                SettingChange::InteractionMode(mode) => settings.interaction_mode = mode,
            }
            self.view.draft = Some(settings.clone());
        }
        if let Some(draft) = output.submit {
            let thread_id = ThreadId::new();
            let message_id = MessageId::new();
            let title = if draft.text.is_empty() {
                derive_title(
                    draft
                        .files
                        .first()
                        .map(SelectedAttachment::name)
                        .unwrap_or_default(),
                )
            } else {
                derive_title(&draft.text)
            };
            let text = draft.text.clone();
            let files = draft.files.clone();
            self.view.pending_messages.insert(
                message_id.clone(),
                PendingMessage {
                    key,
                    thread_id: thread_id.clone(),
                    draft,
                },
            );
            self.outbox.push(ClientCommand::CreateThread(
                Box::new(CreateThreadInput {
                    thread_id: thread_id.clone(),
                    project_id: project.id.clone(),
                    title,
                    model_selection: ModelSelection {
                        provider_instance_id: settings.provider.clone(),
                        model: settings.model.clone(),
                        options: settings
                            .effort
                            .as_ref()
                            .map(|effort| {
                                [("effort".to_owned(), serde_json::Value::from(effort.clone()))]
                                    .into_iter()
                                    .collect()
                            })
                            .unwrap_or_default(),
                    },
                    runtime_mode: settings.runtime_mode.clone(),
                    interaction_mode: settings.interaction_mode.clone(),
                    branch: None,
                    worktree_path: None,
                    worktree_isolation: settings.worktree_isolation,
                    initial_message: Some(MessageInput {
                        message_id,
                        text,
                        attachments: vec![],
                        output_schema: None,
                    }),
                }),
                files,
            ));
        }
    }

    fn welcome(&mut self, ui: &mut Ui) {
        drag_area(
            ui,
            egui::Rect::from_min_size(ui.max_rect().min, vec2(ui.available_width(), 28.0)),
            "welcome-drag",
        );
        ui.add_space((ui.available_height() * 0.24).max(40.0));
        column(ui, 520.0, |ui| {
            widgets::logomark(ui, 40.0);
            ui.add_space(20.0);
            ui.label(
                RichText::new("Run coding agents on your own folders")
                    .font(theme::medium(24.0))
                    .color(theme::text_strong()),
            );
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Each thread keeps the conversation, tool calls, diffs and approvals \
                         from one agent, saved on this machine. Add a project folder to start \
                         the first one.",
                    )
                    .font(theme::body(14.0))
                    .color(theme::text_muted()),
                )
                .wrap(),
            );
            ui.add_space(24.0);
            if self.view.add_project.is_none()
                && widgets::button(
                    ui,
                    ButtonKind::Primary,
                    Some(Icon::Folder),
                    "Add your first project",
                )
                .clicked()
            {
                self.view.add_project = Some(ProjectForm::default());
                ui.ctx().request_repaint();
            }
            let agents = self
                .model
                .providers
                .iter()
                .filter(|provider| provider.instance_id != "replay")
                .collect::<Vec<_>>();
            ui.add_space(40.0);
            widgets::caption(
                ui,
                if agents.is_empty() {
                    "No agents turned on"
                } else {
                    "Agents found on this machine"
                },
            );
            ui.add_space(8.0);
            // Settings always contains Agents; here the link only earns its
            // place when nothing is turned on and the user must go there first.
            if agents.is_empty() {
                if widgets::button(ui, ButtonKind::Ghost, Some(Icon::Robot), "Manage agents")
                    .clicked()
                {
                    self.open_agent_settings();
                    ui.ctx().request_repaint();
                }
                return;
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(16.0, 8.0);
                for provider in agents {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (mark, _) = ui.allocate_exact_size(
                            egui::Vec2::splat(widgets::ICON_LABEL),
                            Sense::hover(),
                        );
                        pickers::provider_mark(&provider.instance_id).paint(
                            ui,
                            mark,
                            theme::text_muted(),
                        );
                        ui.label(
                            RichText::new(&provider.display_name)
                                .font(theme::body(13.0))
                                .color(theme::text()),
                        );
                    });
                }
            });
        });
    }

    /// Confirms a permanent delete. The dialog closes by itself if the thread
    /// is deleted or unarchived elsewhere while it is open.
    fn delete_dialog(&mut self, context: &Context) {
        let Some(thread) = self
            .view
            .delete
            .as_ref()
            .and_then(|id| self.thread_summary(id))
            .filter(|thread| thread.archived_at.is_some())
        else {
            self.view.delete = None;
            return;
        };
        let connected = self.model.connection == ConnectionState::Connected;
        let managed_branch = sidebar::managed_branch(&thread);
        let modal = widgets::dialog("delete-thread").show(context, |ui| {
            ui.set_width(ui.ctx().content_rect().width().min(420.0) - 40.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.label(
                RichText::new("Delete this thread?")
                    .font(theme::medium(17.0))
                    .color(theme::text_strong()),
            );
            let body = |ui: &mut Ui, text: String| {
                ui.label(RichText::new(text).font(theme::body(13.0)).color(theme::text_muted()));
            };
            body(
                ui,
                format!(
                    "“{}” and its messages, attachments and file history are deleted permanently.",
                    thread.title
                ),
            );
            if let Some(branch) = managed_branch {
                body(
                    ui,
                    format!(
                        "Its worktree is removed, including uncommitted changes. Commits stay on branch {branch}."
                    ),
                );
            }
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let delete = ui
                    .add_enabled_ui(connected, |ui| {
                        widgets::button(ui, ButtonKind::Danger, Some(Icon::Trash), "Delete")
                    })
                    .inner
                    .clicked();
                let cancel = widgets::button(ui, ButtonKind::Secondary, None, "Cancel").clicked();
                (delete, cancel)
            })
            .inner
        });
        let (delete, cancel) = modal.inner;
        if delete {
            self.outbox.push(ClientCommand::DeleteThread {
                thread_id: thread.id,
            });
        }
        if delete || cancel || modal.should_close() {
            self.view.delete = None;
        }
    }

    fn toasts(&mut self, context: &Context) {
        if self.model.errors.is_empty() {
            return;
        }
        let mut dismiss = None;
        egui::Area::new(Id::unique("toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, vec2(-20.0, -20.0))
            .order(egui::Order::Foreground)
            .show(context, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                for (index, error) in self.model.errors.iter().enumerate() {
                    Frame::new()
                        .fill(theme::raised())
                        .stroke(Stroke::new(1.0_f32, theme::border_strong()))
                        .corner_radius(CornerRadius::same(theme::RADIUS_LG))
                        .inner_margin(Margin::symmetric(14, 12))
                        .shadow(theme::popup_shadow())
                        .show(ui, |ui| {
                            ui.set_width(340.0);
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                widgets::icon(
                                    ui,
                                    Icon::Alert,
                                    widgets::ICON_LABEL,
                                    theme::danger(),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                                    if widgets::icon_button(ui, Icon::Cross, 20.0, "Dismiss")
                                        .clicked()
                                    {
                                        dismiss = Some(index);
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(error)
                                                    .font(theme::body(13.0))
                                                    .color(theme::text()),
                                            )
                                            .wrap(),
                                        );
                                    });
                                });
                            });
                        });
                }
            });
        if let Some(index) = dismiss {
            self.model.dismiss_error(index);
        }
    }
}

fn update_for(thread: &Thread, change: SettingChange) -> UpdateThreadInput {
    let mut update = UpdateThreadInput {
        thread_id: thread.id.clone(),
        title: None,
        model_selection: None,
        runtime_mode: None,
        interaction_mode: None,
        worktree_isolation: None,
    };
    match change {
        SettingChange::Provider(provider) => {
            update.model_selection = Some(ModelSelection {
                provider_instance_id: provider,
                model: None,
                options: Default::default(),
            });
        }
        SettingChange::Model(model) => {
            let mut selection = ModelSelection {
                model,
                ..thread.model_selection.clone()
            };
            selection.options.remove("effort");
            selection.options.remove("reasoningEffort");
            update.model_selection = Some(selection);
        }
        SettingChange::Effort(effort) => {
            let mut selection = thread.model_selection.clone();
            if let Some(effort) = effort {
                selection
                    .options
                    .insert("effort".to_owned(), serde_json::Value::from(effort));
            } else {
                selection.options.remove("effort");
                selection.options.remove("reasoningEffort");
            }
            update.model_selection = Some(selection);
        }
        SettingChange::WorktreeIsolation(isolate) => update.worktree_isolation = Some(isolate),
        SettingChange::RuntimeMode(mode) => update.runtime_mode = Some(mode),
        SettingChange::InteractionMode(mode) => update.interaction_mode = Some(mode),
    }
    update
}

/// Fades the transcript into the background at an edge of its viewport.
fn fade(ui: &Ui, rect: egui::Rect, top: bool) {
    let clear = egui::Color32::TRANSPARENT;
    let (upper, lower) = if top {
        (theme::bg(), clear)
    } else {
        (clear, theme::bg())
    };
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), upper);
    mesh.colored_vertex(rect.right_top(), upper);
    mesh.colored_vertex(rect.left_bottom(), lower);
    mesh.colored_vertex(rect.right_bottom(), lower);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    ui.painter().add(mesh);
}

/// Lays out content in a centered column at most `max_width` wide, keeping
/// a gutter on narrow windows.
fn column<R>(ui: &mut Ui, max_width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let available = ui.available_width();
    let width = (available - 48.0).clamp(0.0, max_width);
    let margin = ((available - width) / 2.0).max(0.0);
    ui.horizontal(|ui| {
        ui.add_space(margin);
        ui.vertical(|ui| {
            ui.set_width(width);
            add(ui)
        })
        .inner
    })
    .inner
}

impl Shell {
    /// The update banner: quiet unless there is something worth one click.
    fn update_banner(&mut self, ui: &mut Ui) {
        let Some(kind) = self.updates.banner() else {
            return;
        };
        let mut action = None;
        Frame::new()
            .fill(theme::accent_wash())
            .stroke(Stroke::new(1.0, theme::accent().gamma_multiply(0.25)))
            .inner_margin(Margin::symmetric(20, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    widgets::icon(ui, Icon::Download, widgets::ICON_INLINE, theme::accent());
                    ui.add_space(4.0);
                    let text = match &kind {
                        update::Banner::Ready { version } => {
                            format!(
                                "Meridian {version} is downloaded and verified — restart to update."
                            )
                        }
                        update::Banner::Manual { version } => {
                            format!("Meridian {version} is available.")
                        }
                        update::Banner::Installing => "Finishing the update…".to_owned(),
                    };
                    ui.label(
                        RichText::new(text)
                            .font(theme::body(13.0))
                            .color(theme::text()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if matches!(
                            kind,
                            update::Banner::Ready { .. } | update::Banner::Manual { .. }
                        ) && widgets::button(ui, ButtonKind::Ghost, None, "Dismiss").clicked()
                        {
                            action = Some("dismiss");
                        }
                        match &kind {
                            update::Banner::Ready { .. } => {
                                if widgets::button(
                                    ui,
                                    ButtonKind::Primary,
                                    None,
                                    "Restart to update",
                                )
                                .clicked()
                                {
                                    action = Some("restart");
                                }
                            }
                            update::Banner::Manual { .. } => {
                                if widgets::button(ui, ButtonKind::Primary, None, "Download")
                                    .clicked()
                                {
                                    ui.ctx().open_url(egui::OpenUrl::new_tab(
                                        "https://getmeridian-app.com",
                                    ));
                                    action = Some("dismiss");
                                }
                            }
                            update::Banner::Installing => {}
                        }
                    });
                });
            });
        match action {
            Some("restart") => self.updates.restart_to_update(),
            Some("dismiss") => self.updates.dismiss_banner(),
            _ => {}
        }
    }
}

fn banner(ui: &mut Ui) {
    Frame::new()
        .fill(theme::danger_wash())
        .stroke(Stroke::new(1.0, theme::danger().gamma_multiply(0.25)))
        .inner_margin(Margin::symmetric(20, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                widgets::icon(ui, Icon::Alert, widgets::ICON_INLINE, theme::danger());
                ui.label(
                    RichText::new(
                        "Lost connection to the Meridian server. Restart the app to reconnect.",
                    )
                    .font(theme::body(13.0))
                    .color(theme::text()),
                );
            });
        });
}

/// Empty space that moves the window, for layouts drawn under the title bar.
pub(crate) fn drag_region(ui: &mut Ui, height: f32) -> egui::Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    drag_area(ui, rect, "sidebar-drag");
    rect
}

fn drag_area(ui: &mut Ui, rect: egui::Rect, id: &str) {
    let response = ui.interact(rect, ui.make_persistent_id(id), Sense::click_and_drag());
    if response.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if response.double_clicked() {
        let maximized = ui.input(|input| input.viewport().maximized.unwrap_or(false));
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    }
}

fn expand_home(path: &str) -> String {
    match (path.strip_prefix('~'), std::env::var("HOME")) {
        (Some(rest), Ok(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{home}{rest}")
        }
        _ => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::derive_title;

    #[test]
    fn titles_come_from_the_first_line_and_stop_at_a_word() {
        assert_eq!(
            derive_title("\n  Fix the   login bug\nmore detail"),
            "Fix the login bug"
        );
        let long = "Refactor the provider registry so that every adapter reports capabilities consistently";
        let title = derive_title(long);
        assert!(title.ends_with('…'));
        assert!(title.chars().count() <= 56);
        assert!(long.starts_with(title.trim_end_matches('…')));
        assert_eq!(derive_title("   "), "New thread");
    }
}
