use meridian_core::domain::{ProviderRequestKind, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{MessageId, TurnItemId};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::ProviderEvent;
use std::collections::HashMap;

pub(super) struct Item {
    pub(super) id: TurnItemId,
    pub(super) parent: Option<TurnItemId>,
    pub(super) kind: TurnItemKind,
    pub(super) status: TurnItemStatus,
    pub(super) title: Option<String>,
    pub(super) text: String,
}

#[derive(Default)]
pub(super) struct Report {
    pub(super) items: Vec<Item>,
    pub(super) replies: Vec<(MessageId, String)>,
    pub(super) asked: Vec<(Option<TurnItemId>, ProviderRequestKind, String)>,
    pub(super) withdrawn: usize,
    pub(super) usage_reports: usize,
    pub(super) outcome: Option<TerminalRunStatus>,
}

impl Report {
    pub(super) fn record(&mut self, event: ProviderEvent) {
        assert_eq!(
            self.outcome, None,
            "reported after the turn finished: {event:?}"
        );
        match event {
            ProviderEvent::AssistantDelta {
                message_id, text, ..
            } => match self.replies.iter_mut().find(|reply| reply.0 == message_id) {
                Some(reply) => reply.1.push_str(&text),
                None => self.replies.push((message_id, text)),
            },
            ProviderEvent::TurnItemUpdate {
                item_id,
                parent_item_id,
                kind,
                status,
                title,
                text,
                append_text,
                ..
            } => {
                let index = self.items.iter().position(|item| item.id == item_id);
                let index = index.unwrap_or_else(|| {
                    if let Some(parent) = &parent_item_id {
                        let launch = self.items.iter().find(|item| item.id == *parent);
                        let launch = launch.expect("a launch is reported before its work");
                        assert_eq!(launch.kind, TurnItemKind::ToolCall);
                    }
                    self.items.push(Item {
                        id: item_id,
                        parent: parent_item_id,
                        kind,
                        status: status.clone(),
                        title: None,
                        text: String::new(),
                    });
                    self.items.len() - 1
                });
                let item = &mut self.items[index];
                item.status = status;
                item.title = title.or(item.title.take());
                if let Some(text) = text {
                    if !append_text {
                        item.text.clear();
                    }
                    item.text.push_str(&text);
                }
            }
            ProviderEvent::PermissionRequested {
                parent_item_id,
                kind,
                prompt,
                ..
            } => {
                self.asked.push((parent_item_id, kind, prompt));
            }
            ProviderEvent::PermissionWithdrawn { .. } => self.withdrawn += 1,
            ProviderEvent::ContextUsage { .. } => self.usage_reports += 1,
            ProviderEvent::TurnFinished { status, .. } => self.outcome = Some(status),
            _ => {}
        }
    }

    pub(super) fn outline(&self) -> Vec<String> {
        let mut below: HashMap<Option<&TurnItemId>, Vec<&Item>> = HashMap::new();
        for item in &self.items {
            below.entry(item.parent.as_ref()).or_default().push(item);
        }
        fn walk(
            below: &HashMap<Option<&TurnItemId>, Vec<&Item>>,
            parent: Option<&TurnItemId>,
            depth: usize,
            lines: &mut Vec<String>,
        ) {
            for item in below.get(&parent).into_iter().flatten() {
                let what = match item.kind {
                    TurnItemKind::ToolCall => format!("tool {}", item.title.as_deref().unwrap()),
                    TurnItemKind::AssistantMessage => format!("said {}", item.text),
                    TurnItemKind::Reasoning => format!("thought {}", item.text),
                    TurnItemKind::Plan => format!("plan {}", item.text),
                    TurnItemKind::Error => format!("error {}", item.text),
                    _ => format!("{:?} {}", item.kind, item.text),
                };
                let status = format!("{:?}", item.status).to_lowercase();
                lines.push(format!("{}{what} ({status})", "  ".repeat(depth)));
                walk(below, Some(&item.id), depth + 1, lines);
            }
        }
        let mut lines = vec![];
        walk(&below, None, 0, &mut lines);
        lines
    }

    pub(super) fn said(&self) -> Vec<&str> {
        self.replies.iter().map(|reply| reply.1.as_str()).collect()
    }

    pub(super) fn askers(&self) -> Vec<Option<&str>> {
        self.asked
            .iter()
            .map(|(parent, ..)| {
                let parent = parent.as_ref()?;
                self.items
                    .iter()
                    .find(|item| item.id == *parent)?
                    .title
                    .as_deref()
            })
            .collect()
    }
}
