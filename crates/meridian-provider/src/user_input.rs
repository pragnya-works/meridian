use crate::{PermissionHandler, ProviderError, ProviderEvent, ProviderTurnRequest};
use meridian_acp::AcpClient;
use meridian_core::domain::ProviderRequestKind;
use meridian_core::ids::{RunId, RuntimeRequestId, ThreadId, TurnItemId};
use meridian_core::user_input::{
    Answers, InputStatus, Question, QuestionForm, QuestionOption, TextAnswer,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinSet};

struct Pending {
    request_id: RuntimeRequestId,
    /// The launch of the sub-agent that asks.
    parent_item_id: Option<TurnItemId>,
    task: AbortHandle,
    form: QuestionForm,
    reply: Reply,
}

pub(crate) struct InputRequests {
    thread_id: ThreadId,
    run_id: RunId,
    handler: Arc<dyn PermissionHandler>,
    events: mpsc::Sender<ProviderEvent>,
    cancel: watch::Receiver<bool>,
    pending: HashMap<String, Pending>,
    tasks: JoinSet<ReadyAnswer>,
}

enum Completion {
    Answer(Option<Answers>),
    Expired,
    Cancelled,
}

pub(crate) struct ReadyAnswer(Value, RuntimeRequestId, Completion);

pub(crate) enum InputAdmission {
    Opened,
    Ignored,
    Unavailable,
}

impl InputRequests {
    pub fn new(
        request: &ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
        cancel: watch::Receiver<bool>,
    ) -> Self {
        Self {
            thread_id: request.thread.id.clone(),
            run_id: request.run.id.clone(),
            handler: request.permission_handler.clone(),
            events,
            cancel,
            pending: HashMap::new(),
            tasks: JoinSet::new(),
        }
    }

    pub async fn open(
        &mut self,
        client: &AcpClient,
        id: Value,
        parent_item_id: Option<TurnItemId>,
        form: Option<(QuestionForm, Reply)>,
        fallback: Reply,
        timeout_ms: Option<u64>,
    ) -> Result<InputAdmission, ProviderError> {
        let key = id.to_string();
        if self.pending.contains_key(&key) {
            return Ok(InputAdmission::Ignored);
        }
        if *self.cancel.borrow() {
            send(client, id, fallback.cancel()).await?;
            return Ok(InputAdmission::Ignored);
        }
        let Some((form, reply)) =
            form.filter(|(form, _)| form.is_valid() && self.pending.len() < 16)
        else {
            send(client, id, fallback.skip()).await?;
            return Ok(InputAdmission::Unavailable);
        };
        let request_id = RuntimeRequestId::new();
        let rx = self.handler.register_user_input(&request_id);
        let mut cancel = self.cancel.clone();
        let generation = request_id.clone();
        let task = self.tasks.spawn(async move {
            let deadline = async {
                match timeout_ms.and_then(|ms| {
                    tokio::time::Instant::now().checked_add(Duration::from_millis(ms))
                }) {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            };
            let result = tokio::select! {
                biased;
                _ = cancel.wait_for(|cancelled| *cancelled) => Completion::Cancelled,
                _ = deadline => Completion::Expired,
                result = rx => match result {
                    Ok(answers) => Completion::Answer(answers),
                    Err(_) => Completion::Cancelled,
                },
            };
            ReadyAnswer(id, generation, result)
        });
        self.pending.insert(
            key,
            Pending {
                request_id: request_id.clone(),
                parent_item_id: parent_item_id.clone(),
                task,
                form: form.clone(),
                reply,
            },
        );
        self.emit(ProviderEvent::PermissionRequested {
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            request_id,
            parent_item_id,
            kind: ProviderRequestKind::UserInput,
            prompt: "Agent needs your input".into(),
            payload: Some(serde_json::to_value(form).expect("question form is serializable")),
        })
        .await?;
        Ok(InputAdmission::Opened)
    }

    /// No question is waiting for the user.
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub async fn next(&mut self) -> ReadyAnswer {
        while let Some(result) = self.tasks.join_next().await {
            if let Ok(answer) = result {
                return answer;
            }
        }
        std::future::pending().await
    }

    pub async fn finish(
        &mut self,
        client: &AcpClient,
        ReadyAnswer(id, generation, result): ReadyAnswer,
    ) -> Result<(), ProviderError> {
        if self
            .pending
            .get(&id.to_string())
            .is_none_or(|pending| pending.request_id != generation)
        {
            return Ok(());
        }
        let Some(pending) = self.remove(&id) else {
            return Ok(());
        };
        let (reply, status) = if *self.cancel.borrow() {
            (pending.reply.cancel(), InputStatus::Closed)
        } else {
            match result {
                Completion::Answer(Some(answers)) if pending.form.accepts(&answers) => (
                    pending.reply.answer(&pending.form, &answers),
                    InputStatus::Sent,
                ),
                Completion::Answer(None) => (pending.reply.skip(), InputStatus::Skipped),
                Completion::Expired => (pending.reply.skip(), InputStatus::Closed),
                _ => (pending.reply.cancel(), InputStatus::Closed),
            }
        };
        let sent = send(client, id, reply).await;
        self.closed(
            pending.request_id,
            if sent.is_ok() {
                status
            } else {
                InputStatus::Unconfirmed
            },
        )
        .await?;
        sent
    }

    pub async fn withdraw(&mut self, id: &Value) -> Result<(), ProviderError> {
        if let Some(pending) = self.remove(id) {
            pending.task.abort();
            self.closed(pending.request_id, InputStatus::Closed).await?;
        }
        Ok(())
    }

    /// Takes back what the sub-agent behind `launch` asked, for an agent that
    /// ends it without saying so.
    pub async fn withdraw_below(&mut self, launch: &TurnItemId) -> Result<(), ProviderError> {
        let asked = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.parent_item_id.as_ref() == Some(launch))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in asked {
            if let Some(pending) = self.take(&key) {
                pending.task.abort();
                self.closed(pending.request_id, InputStatus::Closed).await?;
            }
        }
        Ok(())
    }

    fn remove(&mut self, id: &Value) -> Option<Pending> {
        self.take(&id.to_string())
    }

    fn take(&mut self, key: &str) -> Option<Pending> {
        let pending = self.pending.remove(key)?;
        self.handler.abandon_user_input(&pending.request_id);
        Some(pending)
    }

    async fn closed(
        &self,
        request_id: RuntimeRequestId,
        status: InputStatus,
    ) -> Result<(), ProviderError> {
        self.emit(ProviderEvent::UserInputClosed {
            thread_id: self.thread_id.clone(),
            request_id,
            status,
        })
        .await
    }

    async fn emit(&self, event: ProviderEvent) -> Result<(), ProviderError> {
        self.events
            .send(event)
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)
    }
}

impl Drop for InputRequests {
    fn drop(&mut self) {
        for pending in self.pending.values() {
            self.handler.abandon_user_input(&pending.request_id);
        }
    }
}

async fn send(client: &AcpClient, id: Value, reply: Value) -> Result<(), ProviderError> {
    match tokio::time::timeout(Duration::from_secs(10), client.respond_flushed(id, reply)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(ProviderError::Runtime(
            "could not send the response to the agent".into(),
        )),
    }
}

pub(crate) enum Reply {
    Codex,
    Acp(HashMap<String, Field>),
}

pub(crate) struct Field {
    choice_values: Vec<Value>,
    text_key: String,
}

impl Reply {
    fn skip(&self) -> Value {
        match self {
            Self::Codex => json!({ "answers": {} }),
            Self::Acp(_) => json!({ "action": "decline" }),
        }
    }

    fn cancel(&self) -> Value {
        match self {
            Self::Codex => self.skip(),
            Self::Acp(_) => json!({ "action": "cancel" }),
        }
    }

    fn answer(&self, form: &QuestionForm, answers: &Answers) -> Value {
        let mut content = Map::new();
        for question in &form.questions {
            let Some(answer) = answers.get(&question.id) else {
                continue;
            };
            match self {
                Self::Codex => {
                    let values = answer
                        .choices
                        .iter()
                        .map(|&i| question.options[i].label.as_str())
                        .chain(answer.text.as_ref().map(|text| text.0.as_str()))
                        .collect::<Vec<_>>();
                    content.insert(question.id.clone(), json!({ "answers": values }));
                }
                Self::Acp(fields) => {
                    let field = &fields[&question.id];
                    let mut values = answer
                        .choices
                        .iter()
                        .map(|&i| field.choice_values[i].clone());
                    if question.multiple && !answer.choices.is_empty() {
                        content.insert(question.id.clone(), Value::Array(values.collect()));
                    } else if let Some(value) = values.next() {
                        content.insert(question.id.clone(), value);
                    }
                    if let Some(text) = &answer.text {
                        content.insert(field.text_key.clone(), Value::String(text.0.clone()));
                    }
                }
            }
        }
        match self {
            Self::Codex => json!({ "answers": content }),
            Self::Acp(_) => json!({ "action": "accept", "content": content }),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexQuestion {
    id: String,
    header: Option<String>,
    question: String,
    options: Option<Vec<QuestionOption>>,
    #[serde(default)]
    is_other: bool,
    #[serde(default)]
    is_secret: bool,
}

pub(crate) fn codex_form(params: &Value) -> Option<(QuestionForm, Reply)> {
    let questions = Vec::<CodexQuestion>::deserialize(params.get("questions")?).ok()?;
    let questions = questions
        .into_iter()
        .map(|q| {
            let text = if q.is_other || q.options.as_ref().is_none_or(Vec::is_empty) {
                TextAnswer::Instead
            } else {
                TextAnswer::None
            };
            Question {
                id: q.id,
                header: q.header,
                prompt: q.question,
                options: q.options.unwrap_or_default(),
                multiple: false,
                required: false,
                secret: q.is_secret,
                text,
            }
        })
        .collect();
    Some((
        QuestionForm {
            intro: None,
            questions,
        },
        Reply::Codex,
    ))
}

fn string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)?
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

fn enum_entries(schema: &Value) -> Option<Vec<(QuestionOption, Value)>> {
    if let Some(list) = schema
        .get("oneOf")
        .or_else(|| schema.get("anyOf"))?
        .as_array()
    {
        return list
            .iter()
            .map(|entry| {
                let value = entry.get("const")?.as_str()?;
                Some((
                    QuestionOption {
                        label: string(entry, "title").unwrap_or_else(|| value.to_owned()),
                        description: string(entry, "description"),
                    },
                    json!(value),
                ))
            })
            .collect();
    }
    None
}

fn options(schema: &Value) -> Option<Vec<(QuestionOption, Value)>> {
    if schema.get("oneOf").is_some() || schema.get("anyOf").is_some() {
        return enum_entries(schema);
    }
    let values = schema.get("enum")?.as_array()?;
    values
        .iter()
        .enumerate()
        .map(|(i, value)| {
            let title = schema
                .get("enumNames")
                .and_then(|names| names.get(i))
                .and_then(Value::as_str);
            Some((
                QuestionOption {
                    label: title.unwrap_or(value.as_str()?).to_owned(),
                    description: None,
                },
                value.clone(),
            ))
        })
        .collect()
}

/// OpenCode's optional `_custom` field replaces a single selection or extends
/// a multi-selection. Claude's bridge uses it for either a custom answer or a note.
pub(crate) fn acp_form(params: &Value, opencode: bool) -> Option<(QuestionForm, Reply)> {
    if params
        .get("mode")
        .and_then(Value::as_str)
        .is_some_and(|mode| mode != "form")
    {
        return None;
    }
    let schema = params.get("requestedSchema")?;
    let fields = schema.get("properties")?.as_object()?;
    let required = |key: &str| {
        schema
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(key)))
    };
    let question_index = |key: &str| {
        let prefix = if opencode { "q" } else { "question_" };
        key.strip_prefix(prefix)?.parse::<usize>().ok()
    };
    let is_companion = |key: &str| {
        let field = &fields[key];
        key.strip_suffix("_custom")
            .filter(|base| opencode || question_index(base).is_some())
            .filter(|base| {
                fields
                    .get(*base)
                    .is_some_and(|field| options(field).is_some() || field["type"] == "array")
            })
            .is_some_and(|_| {
                field["type"] == "string"
                    && field.get("enum").is_none()
                    && field.get("oneOf").is_none()
                    && field.get("anyOf").is_none()
                    && !required(key)
            })
    };
    let mut fields_ordered = fields
        .iter()
        .filter(|(key, _)| !is_companion(key))
        .collect::<Vec<_>>();
    fields_ordered.sort_by_key(|(key, _)| question_index(key));
    let single = fields_ordered.len() == 1;
    let mut questions = Vec::new();
    let mut bindings = HashMap::new();
    for (key, field) in fields_ordered {
        let custom = format!("{key}_custom");
        let companion = fields.contains_key(&custom) && is_companion(&custom);
        let (multiple, entries) = match field.get("type")?.as_str()? {
            "array" => (true, options(field.get("items")?)?),
            "string"
                if field.get("enum").is_some()
                    || field.get("oneOf").is_some()
                    || field.get("anyOf").is_some() =>
            {
                (false, options(field)?)
            }
            "string" => (false, vec![]),
            "boolean" => (
                false,
                [("Yes", true), ("No", false)]
                    .into_iter()
                    .map(|(label, value)| {
                        (
                            QuestionOption {
                                label: label.into(),
                                description: None,
                            },
                            json!(value),
                        )
                    })
                    .collect(),
            ),
            _ => return None,
        };
        let (options, values) = entries.into_iter().unzip::<_, _, Vec<_>, Vec<_>>();
        let header = string(field, "title");
        let prompt = string(field, "description")
            .or_else(|| {
                (single && companion)
                    .then(|| string(params, "message"))
                    .flatten()
            })
            .or_else(|| header.clone())
            .unwrap_or_else(|| key.clone());
        let text = if options.is_empty() || (opencode && companion && !multiple) {
            TextAnswer::Instead
        } else if companion {
            TextAnswer::Alongside
        } else {
            TextAnswer::None
        };
        let secret =
            field["format"] == "password" || (companion && fields[&custom]["format"] == "password");
        questions.push(Question {
            id: key.clone(),
            header: header.filter(|header| header != &prompt),
            prompt,
            options,
            multiple,
            required: required(key),
            secret,
            text,
        });
        bindings.insert(
            key.clone(),
            Field {
                choice_values: values,
                text_key: if companion { custom } else { key.clone() },
            },
        );
    }
    let intro =
        string(params, "message").filter(|message| !questions.iter().any(|q| &q.prompt == message));
    Some((QuestionForm { intro, questions }, Reply::Acp(bindings)))
}
