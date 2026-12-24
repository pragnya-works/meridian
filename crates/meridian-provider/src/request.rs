use super::permission::PermissionHandler;
use meridian_core::domain::{Attachment, Message, ProviderRequestKind, Run, RuntimeMode, Thread};
use meridian_core::handoff::Conversation;
use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone)]
pub struct ProviderTurnRequest {
    pub thread: Thread,
    pub run: Run,
    pub prompt: Message,
    pub attachments: Vec<ProviderAttachment>,
    pub workspace_root: String,
    pub permission_handler: Arc<dyn PermissionHandler>,
    pub conversation: Conversation,
    pub tool_servers: Vec<serde_json::Value>,
}

#[derive(Clone)]
pub struct IsolatedPrompt {
    pub thread: Thread,
    pub prompt: String,
    pub limit: OutputLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputLimit {
    Line,
    Bytes(usize),
}

impl OutputLimit {
    pub(crate) fn reached(self, output: &str) -> bool {
        match self {
            Self::Line => output.len() >= LINE_OUTPUT_BYTES || output.contains('\n'),
            Self::Bytes(limit) => output.len() >= limit,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProviderAttachment {
    pub metadata: Attachment,
    pub path: PathBuf,
}

impl ProviderAttachment {
    pub(crate) fn native_image(&self) -> bool {
        self.metadata.size <= 4 * 1024 * 1024
            && matches!(
                self.metadata.media_type.as_str(),
                "image/png" | "image/jpeg"
            )
    }
}

const LINE_OUTPUT_BYTES: usize = 256;

pub(crate) fn prompt_text(text: &str, attachments: &[ProviderAttachment]) -> String {
    if attachments.is_empty() {
        return text.to_owned();
    }
    use std::fmt::Write as _;
    let mut prompt = text.to_owned();
    if !prompt.is_empty() {
        prompt.push_str("\n\n");
    }
    prompt.push_str("Attached files (read from these paths on the agent host as needed):\n");
    for file in attachments {
        let _ = writeln!(prompt, "- {:?}: {:?}", file.metadata.name, file.path);
    }
    prompt
}

pub(crate) fn turn_cwd(request: &ProviderTurnRequest) -> String {
    request
        .thread
        .worktree_path
        .clone()
        .unwrap_or_else(|| request.workspace_root.clone())
}

pub(crate) fn auto_approves(mode: &RuntimeMode, kind: &ProviderRequestKind) -> bool {
    match mode {
        RuntimeMode::FullAccess | RuntimeMode::Auto => true,
        RuntimeMode::AutoAcceptEdits => matches!(
            kind,
            ProviderRequestKind::FileRead | ProviderRequestKind::FileChange
        ),
        RuntimeMode::ApprovalRequired => matches!(kind, ProviderRequestKind::FileRead),
    }
}
