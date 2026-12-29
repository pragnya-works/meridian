use super::endpoints::decode;
use super::git::GitPending;
use super::protocol::{AgentChange, ClientUpdate, GitReply};
use super::{Connection, Notifier};
use futures_util::SinkExt;
use meridian_core::ids::{
    CheckpointId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId, TurnItemId,
};
use meridian_server::WorkspaceBranch;
use meridian_server::workspace_files::WorkspaceFile;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

pub(super) enum Pending {
    Projects(Option<ProjectId>),
    Threads,
    Providers,
    ProvidersChanged(String),
    CustomModel,
    CustomModelTest,
    ListCustomModels,
    UpdateCustomModel,
    Agents(AgentChange),
    AgentProbe,
    Obsolete,
    Models(String, Option<String>),
    Thread(ThreadId, u64),
    Activity(ThreadId, u64),
    WorkspaceBranch(String),
    Folders(String),
    Search(String),
    WorkspaceFile(ThreadId, String),
    ProjectCreated(ProjectId),
    ProjectDeleted(ProjectId),
    Fork(ThreadId),
    Rewind(ThreadId),
    Submit(MessageId),
    UserInput(RuntimeRequestId),
    QueueEdit(RunId),
    TerminalOpen(ThreadId),
    Ack(&'static str),
    Git(ThreadId, GitPending),
    RevertPreview(CheckpointId),
    RevertRequested(CheckpointId),
    SubAgentMessage(TurnItemId),
}

impl<S> Connection<S>
where
    S: SinkExt<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    pub(super) async fn handle_response(
        &mut self,
        id: String,
        result: Option<Value>,
        error: Option<meridian_server::transport::WireError>,
        notifier: &Notifier,
    ) -> Result<(), String> {
        let Some(pending) = self.pending.remove(&id) else {
            if let Some(error) = error {
                notifier.send(ClientUpdate::Error(error.message));
            }
            return Ok(());
        };
        let result = match error {
            Some(error) => Err(error.message),
            None => Ok(result.unwrap_or(Value::Null)),
        };
        match (pending, result) {
            (Pending::TerminalOpen(thread_id), result) => {
                notifier.send(ClientUpdate::TerminalOpened {
                    thread_id,
                    result: result.and_then(decode),
                });
            }
            (Pending::CustomModel, result) => {
                let result = result.and_then(decode);
                let saved = result.is_ok();
                notifier.send(ClientUpdate::CustomModelAdded(result));
                if saved {
                    self.call("provider.list", json!({}), Pending::Providers)
                        .await?;
                }
            }
            (Pending::CustomModelTest, result) => {
                let result = result.and_then(|value| {
                    if value == Value::Bool(true) {
                        Ok(())
                    } else {
                        Err("Meridian did not confirm the connection test.".into())
                    }
                });
                notifier.send(ClientUpdate::CustomModelTested(result));
            }
            (Pending::ListCustomModels, result) => {
                notifier.send(ClientUpdate::CustomModelsListed(result.and_then(decode)));
            }
            (Pending::Agents(kind), result) => {
                let result = result.and_then(decode);
                let saved = result.is_ok();
                notifier.send(ClientUpdate::AgentsChanged { kind, result });
                if saved {
                    self.call("provider.list", json!({}), Pending::Providers)
                        .await?;
                }
            }
            (Pending::AgentProbe, result) => {
                notifier.send(ClientUpdate::AgentProbed(result.and_then(decode)));
            }
            (Pending::UpdateCustomModel, result) => {
                let result: Result<String, _> = result.and_then(decode);
                if let Ok(id) = &result {
                    for pending in self.pending.values_mut() {
                        if matches!(pending, Pending::Models(provider, _) if provider == id) {
                            *pending = Pending::Obsolete;
                        }
                    }
                }
                let saved = result.is_ok();
                notifier.send(ClientUpdate::CustomModelUpdated(result));
                if saved {
                    self.call("provider.list", json!({}), Pending::Providers)
                        .await?;
                }
            }
            (Pending::Obsolete, _) => {}
            (Pending::Submit(message_id), result) => {
                notifier.send(ClientUpdate::MessageSent {
                    message_id,
                    result: result.map(|_| ()),
                });
            }
            (Pending::Fork(fork_id), result) => {
                notifier.send(ClientUpdate::ThreadForked {
                    fork_id,
                    result: result.map(drop),
                });
            }
            (Pending::Rewind(thread_id), result) => {
                if let Err(message) = &result {
                    notifier.send(ClientUpdate::Error(format!("rewind: {message}")));
                }
                notifier.send(ClientUpdate::ThreadRewound {
                    thread_id,
                    result: result.map(drop),
                });
            }
            (Pending::QueueEdit(run_id), result) => {
                notifier.send(ClientUpdate::QueuedRunEdited {
                    run_id,
                    result: result.map(|_| ()),
                });
            }
            (Pending::UserInput(request_id), result) => {
                notifier.send(ClientUpdate::UserInputResolved {
                    request_id,
                    result: result.map(|_| ()),
                });
            }
            (Pending::Models(provider_instance_id, model), result) => {
                let result = result.and_then(decode);
                notifier.send(ClientUpdate::Models {
                    provider_instance_id,
                    model,
                    result,
                });
            }
            (Pending::WorkspaceBranch(cwd), result) => {
                let branch = result
                    .and_then(decode::<Option<WorkspaceBranch>>)
                    .ok()
                    .flatten()
                    .filter(|workspace| workspace.cwd == cwd)
                    .map(|workspace| workspace.branch);
                notifier.send(ClientUpdate::WorkspaceBranch { cwd, branch });
            }
            (Pending::Folders(query), result) => {
                let result = result.and_then(decode);
                notifier.send(ClientUpdate::Folders { query, result });
            }
            (Pending::Search(query), result) => {
                let result = result.and_then(decode);
                notifier.send(ClientUpdate::MessagesFound { query, result });
            }
            (Pending::ProjectDeleted(project_id), Ok(_)) => {
                notifier.send(ClientUpdate::ProjectDeleted(project_id));
                self.call("project.list", json!({}), Pending::Projects(None))
                    .await?;
            }
            (Pending::WorkspaceFile(thread_id, path), result) => {
                let notifier = notifier.clone();
                tokio::task::spawn_blocking(move || {
                    let result = result
                        .and_then(decode::<WorkspaceFile>)
                        .map(crate::file_inspector::load);
                    notifier.send(ClientUpdate::WorkspaceFile {
                        thread_id,
                        path,
                        result,
                    });
                });
            }
            (Pending::Git(thread_id, pending), result) => {
                let notifier = notifier.clone();
                tokio::task::spawn_blocking(move || {
                    let reply = match pending {
                        GitPending::Status => {
                            GitReply::Status(result.and_then(decode).map(Box::new))
                        }
                        GitPending::Diff(scope) => {
                            GitReply::Diff(scope, result.and_then(decode).map(Box::new))
                        }
                        GitPending::CommitDraft => GitReply::CommitDraft(result.and_then(decode)),
                        GitPending::PullRequestDraft => {
                            GitReply::PullRequestDraft(result.and_then(decode))
                        }
                        GitPending::Requested(operation_id) => GitReply::Requested {
                            operation_id,
                            result: result.map(drop),
                        },
                    };
                    notifier.send(ClientUpdate::Git { thread_id, reply });
                });
            }
            (Pending::RevertPreview(checkpoint_id), result) => {
                let result = result.and_then(decode).map(Box::new);
                notifier.send(ClientUpdate::RevertPreview {
                    checkpoint_id,
                    result,
                });
            }
            (Pending::RevertRequested(checkpoint_id), result) => {
                notifier.send(ClientUpdate::RevertRequested {
                    checkpoint_id,
                    result: result.map(drop),
                });
            }
            (Pending::SubAgentMessage(message_id), result) => {
                notifier.send(ClientUpdate::SubAgentMessageSent {
                    message_id,
                    result: result.map(drop),
                });
            }
            (Pending::Thread(thread_id, load_id), result) => {
                notifier.send(match result.and_then(decode) {
                    Ok(state) => ClientUpdate::ThreadState {
                        thread_id,
                        load_id,
                        state: Box::new(state),
                    },
                    Err(message) => ClientUpdate::ThreadLoadFailed {
                        thread_id,
                        load_id,
                        message,
                    },
                });
            }
            (pending @ Pending::Projects(_), Ok(value)) => {
                pending.deliver(value, ClientUpdate::Projects, notifier);
            }
            (pending @ Pending::Threads, Ok(value)) => {
                pending.deliver(value, ClientUpdate::Threads, notifier);
            }
            (pending @ Pending::Providers, Ok(value)) => {
                pending.deliver(value, ClientUpdate::Providers, notifier);
            }
            (ref pending @ Pending::ProvidersChanged(ref provider_instance_id), Ok(value)) => {
                if pending.deliver(value, ClientUpdate::Providers, notifier) {
                    notifier.send(ClientUpdate::ProviderChanged(provider_instance_id.clone()));
                }
            }
            (ref pending @ Pending::Activity(ref thread_id, load_id), Ok(value)) => {
                let update = |state| ClientUpdate::ThreadActivity {
                    thread_id: thread_id.clone(),
                    load_id,
                    state: Box::new(state),
                };
                pending.deliver(value, update, notifier);
            }
            (Pending::Activity(..), Err(_)) => {}
            (pending, Err(message)) => pending.report(message, notifier),
            (Pending::ProjectCreated(project_id), Ok(_)) => {
                self.call(
                    "project.list",
                    json!({}),
                    Pending::Projects(Some(project_id)),
                )
                .await?;
            }
            (Pending::Ack(_), Ok(_)) => {}
        }
        Ok(())
    }
}

impl Pending {
    fn deliver<T: serde::de::DeserializeOwned>(
        &self,
        value: Value,
        update: impl FnOnce(T) -> ClientUpdate,
        notifier: &Notifier,
    ) -> bool {
        match decode(value) {
            Ok(decoded) => {
                notifier.send(update(decoded));
                true
            }
            Err(message) => {
                self.report(message, notifier);
                false
            }
        }
    }

    fn report(&self, message: String, notifier: &Notifier) {
        notifier.send(match self {
            Self::ProjectCreated(project_id) | Self::Projects(Some(project_id)) => {
                ClientUpdate::ProjectCreationFailed {
                    project_id: project_id.clone(),
                    message,
                }
            }
            Self::ProjectDeleted(project_id) => ClientUpdate::ProjectDeletionFailed {
                project_id: project_id.clone(),
                message,
            },
            _ => ClientUpdate::Error(format!("{}: {message}", self.describe())),
        });
    }

    fn describe(&self) -> &'static str {
        match self {
            Self::Projects(_) => "project.list",
            Self::Threads => "thread.list",
            Self::Providers | Self::ProvidersChanged(_) => "provider.list",
            Self::CustomModel => "provider.addCustomModel",
            Self::CustomModelTest => "provider.testCustomModel",
            Self::ListCustomModels => "provider.listCustomModels",
            Self::UpdateCustomModel => "provider.updateCustomModel",
            Self::Agents(AgentChange::Reload) => "provider.reloadAgents",
            Self::Agents(AgentChange::Save) => "provider.saveAgent",
            Self::Agents(AgentChange::Enable) => "provider.setAgentEnabled",
            Self::Agents(AgentChange::Remove) => "provider.removeAgent",
            Self::AgentProbe => "provider.probeAgent",
            Self::Obsolete => "obsolete request",
            Self::Models(..) => "provider.models",
            Self::Thread(..) | Self::Activity(..) => "thread.get",
            Self::WorkspaceBranch(_) => "workspace.branch",
            Self::Folders(_) => "workspace.folders",
            Self::Search(_) => "search messages",
            Self::WorkspaceFile(..) => "workspace.file",
            Self::Git(..) => "git",
            Self::RevertPreview(_) | Self::RevertRequested(_) => "revert files",
            Self::SubAgentMessage(_) => "message sub-agent",
            Self::ProjectCreated(_) => "project.create",
            Self::ProjectDeleted(_) => "project.delete",
            Self::Fork(_) => "branch thread",
            Self::Rewind(_) => "rewind",
            Self::Submit(_) => "send message",
            Self::UserInput(_) => "answer question",
            Self::QueueEdit(_) => "edit queued message",
            Self::TerminalOpen(_) => "open terminal",
            Self::Ack(method) => method,
        }
    }
}
