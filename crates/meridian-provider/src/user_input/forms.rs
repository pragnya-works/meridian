use super::grok;
use meridian_core::user_input::{Answers, Question, QuestionForm, QuestionOption, TextAnswer};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

pub(crate) enum Reply {
    Codex,
    Acp(HashMap<String, Field>),
    Grok(Vec<(String, String)>),
    GrokPlan,
}

pub(crate) struct Field {
    choice_values: Vec<Value>,
    text_key: String,
}

impl Reply {
    pub(super) fn skip(&self) -> Value {
        match self {
            Self::Codex => json!({ "answers": {} }),
            Self::Acp(_) => json!({ "action": "decline" }),
            Self::Grok(_) | Self::GrokPlan => json!({ "outcome": "cancelled" }),
        }
    }

    pub(super) fn cancel(&self) -> Value {
        match self {
            Self::Codex => self.skip(),
            Self::Acp(_) => json!({ "action": "cancel" }),
            Self::Grok(_) => json!({ "outcome": "cancelled" }),
            Self::GrokPlan => json!({ "outcome": "abandoned" }),
        }
    }

    pub(super) fn answer(&self, form: &QuestionForm, answers: &Answers) -> Value {
        match self {
            Self::Grok(asked) => return grok::answer_questions(asked, form, answers),
            Self::GrokPlan => return grok::answer_plan(answers),
            Self::Codex | Self::Acp(_) => {}
        }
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
                Self::Grok(_) | Self::GrokPlan => {}
            }
        }
        match self {
            Self::Acp(_) => json!({ "action": "accept", "content": content }),
            _ => json!({ "answers": content }),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexQuestion {
    pub(super) id: String,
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
