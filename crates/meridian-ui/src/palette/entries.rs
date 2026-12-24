//! The rows the palette lists for what is typed, in their sections.

use crate::model::AppModel;
use crate::widgets::Icon;
use egui::{Key, KeyboardShortcut, Modifiers};
use meridian_core::domain::{MessageRole, Thread};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::search::SearchQuery;
use meridian_store::MessageMatch;
use std::cmp::Reverse;

/// Listed before anything is typed.
const RECENT_THREADS: usize = 12;
const MATCHING_THREADS: usize = 20;
const MATCHING_PROJECTS: usize = 5;
/// A query that starts with this lists actions only.
const ACTIONS_ONLY: char = '>';

/// What picking a row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    NewThread,
    OpenFolder,
    CustomModels,
    Settings,
    ToggleSidebar,
    /// A new thread in this project.
    Project(ProjectId),
    Thread(ThreadId),
    /// A thread, at one of its messages.
    Message(ThreadId, MessageId),
}

pub(crate) struct Shortcut {
    pub(crate) keys: KeyboardShortcut,
    mac: &'static str,
    other: &'static str,
}

impl Shortcut {
    pub(super) fn label(&self) -> &'static str {
        if cfg!(target_os = "macos") {
            self.mac
        } else {
            self.other
        }
    }
}

const fn command(key: Key, mac: &'static str, other: &'static str) -> Shortcut {
    Shortcut {
        keys: KeyboardShortcut::new(Modifiers::COMMAND, key),
        mac,
        other,
    }
}

/// The actions that have a shortcut of their own.
pub(super) const SHORTCUTS: [&Target; 4] = [
    &Target::NewThread,
    &Target::OpenFolder,
    &Target::Settings,
    &Target::ToggleSidebar,
];

impl Target {
    pub(super) fn shortcut(&self) -> Option<&'static Shortcut> {
        const NEW_THREAD: Shortcut = command(Key::N, "⌘N", "Ctrl N");
        const OPEN_FOLDER: Shortcut = command(Key::O, "⌘O", "Ctrl O");
        const SETTINGS: Shortcut = command(Key::Comma, "⌘,", "Ctrl ,");
        const SIDEBAR: Shortcut = command(Key::B, "⌘B", "Ctrl B");
        match self {
            Self::NewThread => Some(&NEW_THREAD),
            Self::OpenFolder => Some(&OPEN_FOLDER),
            Self::Settings => Some(&SETTINGS),
            Self::ToggleSidebar => Some(&SIDEBAR),
            _ => None,
        }
    }
}

/// What the typed text asks for.
pub(super) struct Typed {
    actions_only: bool,
    words: Option<SearchQuery>,
    /// The query to search message text for.
    pub(super) searched: Option<String>,
}

impl Typed {
    pub(super) fn parse(input: &str) -> Self {
        let input = input.trim();
        let actions = input.strip_prefix(ACTIONS_ONLY);
        let words = SearchQuery::parse(actions.unwrap_or(input));
        let searched = (actions.is_none() && words.is_some()).then(|| input.to_owned());
        Self {
            actions_only: actions.is_some(),
            words,
            searched,
        }
    }
}

pub(super) struct Entry {
    pub(super) target: Target,
    pub(super) icon: Icon,
    pub(super) title: String,
    /// Where it is, shown quietly at the end of the row.
    pub(super) detail: String,
    /// What was said, under the title.
    pub(super) excerpt: Option<String>,
}

impl Entry {
    fn action(target: Target, icon: Icon, title: &str) -> Self {
        Self {
            target,
            icon,
            title: title.to_owned(),
            detail: String::new(),
            excerpt: None,
        }
    }
}

pub(super) struct Section {
    pub(super) heading: &'static str,
    pub(super) entries: Vec<Entry>,
}

/// The sections for what is typed. `found` are the messages that match it.
pub(super) fn sections(model: &AppModel, typed: &Typed, found: &[&MessageMatch]) -> Vec<Section> {
    let mut buffer = String::new();
    let mut matches = |text: &str| {
        typed
            .words
            .as_ref()
            .is_none_or(|words| words.find(text, &mut buffer).is_some())
    };
    // An action is asked for by the start of its words, so that a thread is
    // not outranked by an action its name happens to occur inside.
    let mut actions = actions(model);
    actions.retain(|action| {
        typed
            .words
            .as_ref()
            .is_none_or(|words| words.starts_words(&action.title))
    });
    let mut sections = vec![Section {
        heading: "Actions",
        entries: actions,
    }];
    if typed.actions_only {
        sections.retain(|section| !section.entries.is_empty());
        return sections;
    }

    let mut titled = Vec::new();
    if typed.words.is_some() {
        let projects = model
            .projects
            .iter()
            .filter(|project| matches(&project.title))
            .take(MATCHING_PROJECTS)
            .map(|project| Entry {
                target: Target::Project(project.id.clone()),
                icon: Icon::Folder,
                title: format!("New thread in {}", project.title),
                detail: project.workspace_root.clone(),
                excerpt: None,
            })
            .collect();
        sections.push(Section {
            heading: "Projects",
            entries: projects,
        });

        // A thread is found by its title, or else by its project and branch.
        let mut threads = model
            .threads
            .iter()
            .filter_map(|thread| {
                let by_title = matches(&thread.title);
                let around = || {
                    let project = model
                        .project(&thread.project_id)
                        .map_or("", |project| &project.title);
                    let branch = thread.branch.as_deref().unwrap_or_default();
                    format!("{}\n{project}\n{branch}", thread.title)
                };
                (by_title || matches(&around())).then_some((thread, !by_title))
            })
            .collect::<Vec<_>>();
        threads.sort_by_key(|(thread, elsewhere)| {
            (
                thread.archived_at.is_some(),
                *elsewhere,
                Reverse(thread.updated_at),
            )
        });
        threads.truncate(MATCHING_THREADS);
        titled.extend(
            threads
                .iter()
                .filter(|(_, elsewhere)| !elsewhere)
                .map(|(thread, _)| thread.id.clone()),
        );
        sections.push(Section {
            heading: "Threads",
            entries: threads
                .iter()
                .map(|(thread, _)| thread_entry(model, thread))
                .collect(),
        });
    } else {
        let mut recent = model
            .threads
            .iter()
            .filter(|thread| thread.archived_at.is_none())
            .filter(|thread| model.selected_thread.as_ref() != Some(&thread.id))
            .collect::<Vec<_>>();
        recent.sort_by_key(|thread| Reverse(thread.updated_at));
        sections.push(Section {
            heading: "Recent threads",
            entries: recent
                .into_iter()
                .take(RECENT_THREADS)
                .map(|thread| thread_entry(model, thread))
                .collect(),
        });
    }

    // A thread deleted since the search is not offered. One listed for its
    // title is not listed again for a message, which its title often repeats.
    let messages = found
        .iter()
        .filter(|found| !titled.contains(&found.thread_id))
        .filter_map(|found| {
            let thread = model
                .threads
                .iter()
                .find(|thread| thread.id == found.thread_id)?;
            let excerpt = match found.role {
                MessageRole::User => format!("You: {}", found.excerpt),
                _ => found.excerpt.clone(),
            };
            Some(Entry {
                target: Target::Message(found.thread_id.clone(), found.message_id.clone()),
                excerpt: Some(excerpt),
                ..thread_entry(model, thread)
            })
        })
        .collect();
    sections.push(Section {
        heading: "Messages",
        entries: messages,
    });
    sections.retain(|section| !section.entries.is_empty());
    sections
}

fn actions(model: &AppModel) -> Vec<Entry> {
    let mut actions = vec![
        Entry::action(Target::OpenFolder, Icon::Folder, "Open folder"),
        Entry::action(Target::CustomModels, Icon::Sliders, "Custom models"),
        Entry::action(Target::Settings, Icon::Gear, "Settings"),
        Entry::action(Target::ToggleSidebar, Icon::Sidebar, "Toggle sidebar"),
    ];
    // A thread needs a project to be in.
    if !model.projects.is_empty() {
        actions.insert(
            0,
            Entry::action(Target::NewThread, Icon::Plus, "New thread"),
        );
    }
    actions
}

fn thread_entry(model: &AppModel, thread: &Thread) -> Entry {
    let project = model
        .project(&thread.project_id)
        .map_or("", |project| &project.title);
    let archived = thread.archived_at.is_some();
    Entry {
        target: Target::Thread(thread.id.clone()),
        icon: if archived { Icon::Archive } else { Icon::Chat },
        title: thread.title.clone(),
        detail: if archived {
            format!("{project} · Archived")
        } else {
            project.to_owned()
        },
        excerpt: None,
    }
}
