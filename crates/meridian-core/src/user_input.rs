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

#[cfg(test)]
mod tests {
    use super::*;

    fn option(label: &str) -> QuestionOption {
        QuestionOption {
            label: label.to_owned(),
            description: Some("description".to_owned()),
        }
    }

    fn question() -> Question {
        Question {
            id: "choice".to_owned(),
            header: Some("Header".to_owned()),
            prompt: "Choose".to_owned(),
            options: vec![option("One"), option("Two")],
            multiple: false,
            required: true,
            secret: false,
            text: TextAnswer::Alongside,
        }
    }

    fn form() -> QuestionForm {
        QuestionForm {
            intro: Some("Intro".to_owned()),
            questions: vec![question()],
        }
    }

    fn answers(answer: Answer) -> Answers {
        BTreeMap::from([("choice".to_owned(), answer)])
    }

    #[test]
    fn a_well_formed_question_form_is_valid() {
        assert!(form().is_valid());
        let mut choices_only = form();
        choices_only.questions[0].text = TextAnswer::None;
        assert!(choices_only.is_valid());
    }

    #[test]
    fn answer_text_debug_output_is_always_redacted() {
        let secret = AnswerText("sensitive answer".to_owned());
        assert_eq!(format!("{secret:?}"), "[redacted]");
        assert!(!format!("{secret:?}").contains("sensitive"));
    }

    #[test]
    fn question_form_validation_enforces_every_bound() {
        let mut invalid = form();
        invalid.intro = Some("x".repeat(16_385));
        assert!(!invalid.is_valid());
        invalid = form();
        invalid.questions.clear();
        assert!(!invalid.is_valid());
        invalid.questions = vec![question(); 41];
        assert!(!invalid.is_valid());

        let cases: Vec<fn(&mut Question)> = vec![
            (|q| q.id = " ".to_owned()),
            (|q| q.id = "x".repeat(513)),
            (|q| q.prompt = " ".to_owned()),
            (|q| q.prompt = "x".repeat(16_385)),
            (|q| q.header = Some("x".repeat(513))),
            (|q| q.options = vec![option("one"); 41]),
            (|q| q.options[0].label = " ".to_owned()),
            (|q| q.options[0].label = "x".repeat(1025)),
            (|q| q.options[1].label = q.options[0].label.clone()),
            (|q| q.options[0].description = Some("x".repeat(8193))),
            (|q| {
                q.options.clear();
                q.text = TextAnswer::None;
            }),
        ];
        for make_invalid in cases {
            let mut invalid = form();
            make_invalid(&mut invalid.questions[0]);
            assert!(!invalid.is_valid());
        }

        let mut duplicate = form();
        duplicate.questions.push(question());
        assert!(!duplicate.is_valid());
    }

    #[test]
    fn answers_must_match_shape_requirements_and_text_mode() {
        assert!(form().accepts(&answers(Answer {
            choices: vec![0],
            text: Some(AnswerText("detail".to_owned())),
        })));
        assert!(!form().accepts(&Answers::new()));
        assert!(!form().accepts(&BTreeMap::from([
            ("unknown".to_owned(), Answer::default(),)
        ])));

        let invalid = [
            Answer {
                choices: vec![0, 1],
                text: None,
            },
            Answer {
                choices: vec![0, 0],
                text: None,
            },
            Answer {
                choices: vec![2],
                text: None,
            },
            Answer::default(),
            Answer {
                choices: vec![],
                text: Some(AnswerText("  ".to_owned())),
            },
            Answer {
                choices: vec![],
                text: Some(AnswerText("x".repeat(MAX_ANSWER_CHARS + 1))),
            },
        ];
        for answer in invalid {
            assert!(!form().accepts(&answers(answer)));
        }

        let mut instead = form();
        instead.questions[0].text = TextAnswer::Instead;
        assert!(instead.accepts(&answers(Answer {
            choices: vec![],
            text: Some(AnswerText("free text".to_owned())),
        })));
        assert!(!instead.accepts(&answers(Answer {
            choices: vec![0],
            text: Some(AnswerText("free text".to_owned())),
        })));

        assert!(form().accepts(&answers(Answer {
            choices: vec![],
            text: Some(AnswerText("x".repeat(MAX_ANSWER_CHARS))),
        })));

        let mut no_text = form();
        no_text.questions[0].text = TextAnswer::None;
        assert!(!no_text.accepts(&answers(Answer {
            choices: vec![0],
            text: Some(AnswerText("not allowed".to_owned())),
        })));
    }

    #[test]
    fn optional_questions_may_be_missing_but_required_questions_may_not() {
        let mut optional = form();
        optional.questions[0].required = false;
        assert!(optional.accepts(&BTreeMap::from([(
            "choice".to_owned(),
            Answer {
                choices: vec![0],
                text: None,
            },
        )])));
        optional.questions.push(Question {
            id: "optional".to_owned(),
            required: false,
            ..question()
        });
        assert!(optional.accepts(&answers(Answer {
            choices: vec![0],
            text: None,
        })));
        assert!(!form().accepts(&BTreeMap::new()));
        let empty_form = QuestionForm {
            intro: None,
            questions: vec![],
        };
        assert!(!empty_form.accepts(&Answers::new()));
    }
}
