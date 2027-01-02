use super::Reply;
use meridian_core::user_input::{Answers, Question, QuestionForm, QuestionOption, TextAnswer};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

const MAX_PROMPT_BYTES: usize = 16_000;

fn clipped(text: &str) -> String {
    let mut end = text.len().min(MAX_PROMPT_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn options(question: &Value) -> Vec<QuestionOption> {
    let mut labels = HashSet::new();
    question["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|option| {
            let label = option["label"].as_str()?;
            labels.insert(label.to_owned()).then(|| QuestionOption {
                label: label.to_owned(),
                description: option["description"].as_str().map(str::to_owned),
            })
        })
        .collect()
}

pub(crate) fn grok_question_form(params: &Value) -> (Option<(QuestionForm, Reply)>, Reply) {
    let mut seen = HashSet::new();
    let mut questions = Vec::new();
    let mut asked = Vec::new();
    for question in params["questions"].as_array().into_iter().flatten() {
        let Some(text) = question["question"].as_str() else {
            continue;
        };
        if !seen.insert(text.to_owned()) {
            continue;
        }
        let id = format!("question_{}", questions.len());
        let options = options(question);
        asked.push((id.clone(), text.to_owned()));
        questions.push(Question {
            id,
            header: None,
            prompt: clipped(text),
            multiple: question["multiSelect"] == true,
            required: false,
            secret: false,
            text: if options.is_empty() {
                TextAnswer::Instead
            } else {
                TextAnswer::Alongside
            },
            options,
        });
    }
    let form = QuestionForm {
        intro: None,
        questions,
    };
    (Some((form, Reply::Grok(asked))), Reply::Grok(Vec::new()))
}

pub(crate) fn grok_plan_form() -> (QuestionForm, Reply) {
    let option = |label: &str, description: &str| QuestionOption {
        label: label.to_owned(),
        description: Some(description.to_owned()),
    };
    let form = QuestionForm {
        intro: None,
        questions: vec![Question {
            id: "plan".to_owned(),
            header: Some("Plan".to_owned()),
            prompt: "Start implementing this plan?".to_owned(),
            options: vec![
                option("Approve", "Leave plan mode and implement it"),
                option("Keep planning", "Stay in plan mode. Type what to change"),
            ],
            multiple: false,
            required: true,
            secret: false,
            text: TextAnswer::Alongside,
        }],
    };
    (form, Reply::GrokPlan)
}

pub(super) fn answer_questions(
    asked: &[(String, String)],
    form: &QuestionForm,
    answers: &Answers,
) -> Value {
    let mut chosen = Map::new();
    let mut annotations = Map::new();
    for question in &form.questions {
        let Some(answer) = answers.get(&question.id) else {
            continue;
        };
        let Some((_, asked)) = asked.iter().find(|(id, _)| id == &question.id) else {
            continue;
        };
        let mut labels: Vec<&str> = answer
            .choices
            .iter()
            .filter_map(|&choice| question.options.get(choice))
            .map(|option| option.label.as_str())
            .collect();
        if let Some(text) = &answer.text {
            annotations.insert(asked.clone(), json!({ "notes": text.0 }));
            if labels.is_empty() {
                labels.push("Other");
            }
        }
        chosen.insert(asked.clone(), json!(labels));
    }
    json!({ "outcome": "accepted", "answers": chosen, "annotations": annotations })
}

pub(super) fn answer_plan(answers: &Answers) -> Value {
    let answer = answers.get("plan");
    if answer.is_some_and(|answer| answer.choices.first() == Some(&0)) {
        return json!({ "outcome": "approved" });
    }
    match answer.and_then(|answer| answer.text.as_ref()) {
        Some(text) => json!({ "outcome": "cancelled", "feedback": text.0 }),
        None => json!({ "outcome": "cancelled" }),
    }
}
