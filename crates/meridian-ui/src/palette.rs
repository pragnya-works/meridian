mod entries;
mod view;

pub(crate) use entries::Target;

use crate::client::{ClientCommand, ClientUpdate};
use crate::model::AppModel;
use egui::{Context, Key, Modifiers};
use entries::{Entry, Section, Typed};
use meridian_core::search::SearchQuery;
use meridian_store::{MessageMatch, MessageMatches};

#[derive(Default)]
pub(crate) struct Palette {
    query: String,
    selected: Option<Target>,
    sent: Option<String>,
    answer: Option<(String, Result<MessageMatches, String>)>,
    pub(crate) returns_focus_to: Option<egui::Id>,
    reveal: bool,
    pub(crate) branchable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Press {
    Up,
    Down,
    Enter,
    Close,
    Run(&'static Target),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Close,
    Run(Target),
}

pub(crate) fn take_keys(ctx: &Context) -> Vec<Press> {
    ctx.input_mut(|input| {
        let mut presses = Vec::new();
        for (key, press) in [
            (Key::ArrowUp, Press::Up),
            (Key::ArrowDown, Press::Down),
            (Key::Escape, Press::Close),
        ] {
            for _ in 0..input.count_and_consume_key(Modifiers::NONE, key) {
                presses.push(press);
            }
        }
        if crate::widgets::consume_plain_enter(input) {
            presses.push(Press::Enter);
        }
        for target in entries::SHORTCUTS {
            if target
                .shortcut()
                .is_some_and(|shortcut| input.consume_shortcut(&shortcut.keys))
            {
                presses.push(Press::Run(target));
            }
        }
        presses
    })
}

impl Palette {
    pub(crate) fn new(focused: Option<egui::Id>) -> Self {
        Self {
            returns_focus_to: focused,
            ..Self::default()
        }
    }

    pub(crate) fn request(&mut self, connected: bool) -> Option<ClientCommand> {
        if !connected {
            return None;
        }
        let wanted = Typed::parse(&self.query).searched?;
        let answered = self
            .answer
            .as_ref()
            .is_some_and(|(query, _)| *query == wanted);
        if answered || self.sent.is_some() {
            return None;
        }
        self.sent = Some(wanted.clone());
        Some(ClientCommand::SearchMessages { query: wanted })
    }

    pub(crate) fn apply(&mut self, update: &ClientUpdate) {
        match update {
            ClientUpdate::Disconnected => {
                self.sent = None;
                self.answer = None;
            }
            ClientUpdate::MessagesFound { query, result } if self.sent.as_ref() == Some(query) => {
                self.sent = None;
                self.answer = Some((query.clone(), result.clone()));
            }
            _ => {}
        }
    }

    fn matches(&self, typed: &Typed) -> Vec<&MessageMatch> {
        let (Some(wanted), Some((answered, Ok(found)))) = (&typed.searched, &self.answer) else {
            return Vec::new();
        };
        if wanted == answered {
            return found.matches.iter().collect();
        }
        let Some(words) = SearchQuery::parse(wanted) else {
            return Vec::new();
        };
        let mut buffer = String::new();
        found
            .matches
            .iter()
            .filter(|found| words.find(&found.excerpt, &mut buffer).is_some())
            .collect()
    }

    fn note(&self, typed: &Typed, connected: bool, rows: usize) -> Option<String> {
        let empty = (rows == 0).then(|| "No matches".to_owned());
        let Some(wanted) = &typed.searched else {
            return empty;
        };
        if !connected {
            return Some("Messages are searched once Meridian reconnects.".to_owned());
        }
        match &self.answer {
            Some((query, Ok(found))) if query == wanted => {
                let more = "More threads have matches. Type more to narrow them down.";
                found.more.then(|| more.to_owned()).or(empty)
            }
            Some((query, Err(error))) if query == wanted => {
                Some(format!("Couldn't search messages: {error}"))
            }
            _ => Some("Searching messages…".to_owned()),
        }
    }

    fn sections(&self, model: &AppModel, typed: &Typed) -> Vec<Section> {
        entries::sections(model, typed, &self.matches(typed), self.branchable)
    }

    fn position(&self, rows: &[&Entry]) -> usize {
        self.selected
            .as_ref()
            .and_then(|selected| rows.iter().position(|row| row.target == *selected))
            .unwrap_or(0)
    }

    fn steer(&mut self, presses: &[Press], rows: &[&Entry]) -> Option<Outcome> {
        let mut at = self.position(rows);
        for press in presses {
            match press {
                Press::Close => return Some(Outcome::Close),
                Press::Run(target) => return Some(Outcome::Run((*target).clone())),
                Press::Enter => {
                    return rows.get(at).map(|row| Outcome::Run(row.target.clone()));
                }
                Press::Up | Press::Down if rows.is_empty() => {}
                Press::Up => at = (at + rows.len() - 1) % rows.len(),
                Press::Down => at = (at + 1) % rows.len(),
            }
            self.reveal = true;
        }
        self.selected = rows.get(at).map(|row| row.target.clone());
        None
    }
}
