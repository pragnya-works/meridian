//! The popover's state: the typed text, the folder listing that answers it,
//! the highlighted row, and what Enter, Tab and the arrows do with them.

use super::{Origin, Pick};
use crate::client::ClientCommand;
use crate::model::{AppModel, ConnectionState};
use crate::theme;
use egui::Rect;
use meridian_server::workspace_files::folders::{Folder, FolderListing};
use std::path::PathBuf;

mod view;

pub(super) struct Popover {
    query: String,
    focus: bool,
    origin: Origin,
    /// The latest answer, which may be for earlier text while typing.
    listing: Option<Result<FolderListing, String>>,
    answered: Option<String>,
    in_flight: Option<String>,
    highlight: usize,
    /// Enter was pressed before the listing for the typed text arrived.
    submit_on_answer: bool,
    problem: Option<Problem>,
    home: Option<PathBuf>,
    /// The first frame registers the closed state so the next ones animate.
    fresh: bool,
    still: bool,
    /// The popover's rect as last drawn, for clicks outside it.
    rect: Option<Rect>,
    /// Opens above its button because its tallest list would run off the
    /// window below it. Decided once, so it never jumps sides while typing.
    above: Option<bool>,
}

/// Why Enter did not add, shown under the field until the text changes.
pub(super) enum Problem {
    Missing {
        path: String,
        nearest: Option<Folder>,
    },
    NotAFolder(String),
    Unreadable(String),
    Rejected(String),
    Failed(String),
}

enum Row<'a> {
    Browse,
    Folder(&'a Folder),
}

impl Popover {
    pub(super) fn new(
        origin: Origin,
        query: String,
        problem: Option<Problem>,
        motion: theme::Motion,
    ) -> Self {
        Self {
            query,
            focus: true,
            origin,
            listing: None,
            answered: None,
            in_flight: None,
            highlight: 0,
            submit_on_answer: false,
            problem,
            home: std::env::home_dir(),
            fresh: true,
            still: motion.is_reduced(),
            rect: None,
            above: None,
        }
    }

    pub(super) fn hangs_from_sidebar(&self) -> bool {
        matches!(self.origin, Origin::Sidebar)
    }

    /// The answer in flight is lost with the connection.
    pub(super) fn disconnected(&mut self) {
        self.in_flight = None;
    }

    /// Asks again for the typed text on the new connection.
    pub(super) fn reconnected(&mut self, outbox: &mut Vec<ClientCommand>) {
        self.answered = None;
        self.request_when_connected(outbox);
    }

    pub(super) fn request(&mut self, model: &AppModel, outbox: &mut Vec<ClientCommand>) {
        if model.connection == ConnectionState::Connected {
            self.request_when_connected(outbox);
        }
    }

    /// Asks for the listing of the typed text. One query is in flight at a
    /// time; text typed meanwhile is asked for when the answer lands.
    fn request_when_connected(&mut self, outbox: &mut Vec<ClientCommand>) {
        if self.in_flight.is_some() || self.answered.as_deref() == Some(self.query.as_str()) {
            return;
        }
        self.in_flight = Some(self.query.clone());
        outbox.push(ClientCommand::ListFolders {
            query: self.query.clone(),
        });
    }

    pub(super) fn answer(
        &mut self,
        query: &str,
        result: Result<FolderListing, String>,
        model: &AppModel,
        outbox: &mut Vec<ClientCommand>,
    ) {
        if self.in_flight.as_deref() == Some(query) {
            self.in_flight = None;
        }
        // An answer for earlier text still beats an older one while typing.
        if self.answered.as_deref() != Some(self.query.as_str()) {
            self.listing = Some(result);
            self.answered = Some(query.to_owned());
            self.highlight = 0;
        }
        self.request(model, outbox);
    }

    fn current(&self) -> bool {
        self.answered.as_deref() == Some(self.query.as_str())
    }

    fn rows(&self) -> Vec<Row<'_>> {
        match &self.listing {
            _ if self.query.trim().is_empty() => {
                let mut rows = vec![Row::Browse];
                if let Some(Ok(FolderListing::Recent { folders })) = &self.listing
                    && self.current()
                {
                    rows.extend(folders.iter().map(Row::Folder));
                }
                rows
            }
            Some(Ok(FolderListing::Matches { exact, folders })) => {
                exact.iter().chain(folders).map(Row::Folder).collect()
            }
            _ => vec![],
        }
    }

    /// The text before the last path separator, which completions keep.
    fn directory_part(&self) -> &str {
        match self.query.rfind(std::path::is_separator) {
            Some(index) => &self.query[..=index],
            None => "",
        }
    }

    fn typed_name(&self) -> &str {
        &self.query[self.directory_part().len()..]
    }

    /// Replaces the typed name with `folder`'s and descends into it.
    /// Returns false when the text already ends inside `folder`.
    fn complete(&mut self, folder: &Folder) -> bool {
        let named = matches!(
            &self.listing,
            Some(Ok(FolderListing::Matches { exact: Some(exact), .. })) if exact == folder
        );
        let separator = std::path::MAIN_SEPARATOR;
        self.query = if named {
            if self.query.ends_with(std::path::is_separator) {
                return false;
            }
            format!("{}{separator}", self.query)
        } else {
            format!("{}{}{separator}", self.directory_part(), folder.name)
        };
        self.problem = None;
        true
    }

    /// What Enter does with nothing to pick: say why nothing was added.
    fn problem_for(&self) -> Option<Problem> {
        let shown = self.query.trim().to_owned();
        match &self.listing {
            Some(Ok(FolderListing::Missing { nearest })) => Some(Problem::Missing {
                path: shown,
                nearest: nearest.clone(),
            }),
            Some(Ok(FolderListing::NotAFolder)) => Some(Problem::NotAFolder(shown)),
            Some(Ok(FolderListing::Unreadable)) => {
                let directory = self.directory_part();
                let directory = if directory.is_empty() { "~" } else { directory };
                Some(Problem::Unreadable(directory.to_owned()))
            }
            Some(Err(message)) => Some(Problem::Failed(message.clone())),
            _ => None,
        }
    }

    fn enter(&mut self) -> Option<Pick> {
        if self.query.trim().is_empty() && self.highlight == 0 {
            // The folder panel row is there before any answer.
            return Some(Pick::Browse);
        }
        if !self.current() {
            // The answer for this text is on its way; Enter acts on it.
            self.submit_on_answer = true;
            return None;
        }
        match self.rows().get(self.highlight) {
            Some(Row::Browse) => Some(Pick::Browse),
            Some(Row::Folder(folder)) => Some(Pick::Folder(folder.path.clone())),
            None => {
                self.problem = self.problem_for();
                None
            }
        }
    }
}
