//! Provider-neutral questions and validation shared by the runtime and desktop.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;

pub const MAX_ANSWER_CHARS: usize = 8_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionForm {
    pub intro: Option<String>,
    pub questions: Vec<Question>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub header: Option<String>,
    pub prompt: String,
    pub options: Vec<QuestionOption>,
    pub multiple: bool,
    pub required: bool,
    pub secret: bool,
    pub text: TextAnswer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAnswer {
    None,
    Instead,
    Alongside,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: Option<String>,
}

pub type Answers = BTreeMap<String, Answer>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    #[serde(default)]
    pub choices: Vec<usize>,
    #[serde(default)]
    pub text: Option<AnswerText>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AnswerText(pub String);

impl fmt::Debug for AnswerText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputStatus {
    Sending,
    Sent,
    Skipped,
    Closed,
    Unconfirmed,
}

impl QuestionForm {
    pub fn is_valid(&self) -> bool {
        let mut ids = HashSet::new();
        self.intro
            .as_ref()
            .is_none_or(|intro| intro.len() <= 16_384)
            && !self.questions.is_empty()
            && self.questions.len() <= 40
            && self.questions.iter().all(|q| {
                let mut labels = HashSet::new();
                !q.id.trim().is_empty()
                    && q.id.len() <= 512
                    && ids.insert(&q.id)
                    && !q.prompt.trim().is_empty()
                    && q.prompt.len() <= 16_384
                    && q.header.as_ref().is_none_or(|header| header.len() <= 512)
                    && q.options.len() <= 40
                    && q.options.iter().all(|option| {
                        !option.label.trim().is_empty()
                            && option.label.len() <= 1024
                            && labels.insert(&option.label)
                            && option
                                .description
                                .as_ref()
                                .is_none_or(|desc| desc.len() <= 8192)
                    })
                    && (!q.options.is_empty() || q.text != TextAnswer::None)
            })
    }

    pub fn accepts(&self, answers: &Answers) -> bool {
        if answers.is_empty() || answers.len() > self.questions.len() {
            return false;
        }
        let mut seen = 0;
        for q in &self.questions {
            let Some(answer) = answers.get(&q.id) else {
                if q.required {
                    return false;
                }
                continue;
            };
            seen += 1;
            if (!q.multiple && answer.choices.len() > 1)
                || answer.choices.len() > q.options.len()
                || answer.choices.iter().enumerate().any(|(i, &choice)| {
                    choice >= q.options.len() || answer.choices[..i].contains(&choice)
                })
            {
                return false;
            }
            match &answer.text {
                None if answer.choices.is_empty() => return false,
                Some(text)
                    if q.text == TextAnswer::None
                        || (q.text == TextAnswer::Instead && !answer.choices.is_empty())
                        || text.0.trim().is_empty()
                        || text.0.chars().take(MAX_ANSWER_CHARS + 1).count() > MAX_ANSWER_CHARS =>
                {
                    return false;
                }
                _ => {}
            }
        }
        seen == answers.len()
    }
}
