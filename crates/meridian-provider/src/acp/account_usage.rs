use super::{AcpProvider, AcpSession, Arc, LaunchProfile};
use crate::usage::{AccountUsage, read_acp};
use serde_json::Value;

pub(super) fn advertises_quota(init: &Value) -> bool {
    init.pointer("/agentCapabilities/quota")
        .is_some_and(Value::is_object)
}

impl AcpProvider {
    pub(super) async fn read_account_usage(&self) -> AccountUsage {
        let profile = self.profile();
        let reading = profile.account_usage().await;
        if Arc::ptr_eq(&profile, &self.profile()) {
            reading
        } else {
            AccountUsage::Unavailable
        }
    }
}

impl LaunchProfile {
    pub(super) fn remember_usage_session(&self, session: &Arc<AcpSession>) {
        if let Ok(mut latest) = self.usage_session.lock() {
            *latest = Arc::downgrade(session);
        }
    }

    fn live_usage_session(&self) -> Option<Arc<AcpSession>> {
        self.usage_session
            .lock()
            .ok()?
            .upgrade()
            .filter(|session| session.client.close_reason().is_none())
    }

    async fn account_usage(self: &Arc<Self>) -> AccountUsage {
        let session = self.live_usage_session();
        let reading = match &session {
            Some(session) if session.account_quota => read_acp(&session.client).await,
            Some(_) => AccountUsage::Unsupported,
            None => self.probe_account_usage().await,
        };
        // The read may have overlapped a turn opening a different connection.
        if self.live_usage_session().as_ref().map(Arc::as_ptr) != session.as_ref().map(Arc::as_ptr)
        {
            return AccountUsage::Unavailable;
        }
        reading
    }

    async fn probe_account_usage(self: &Arc<Self>) -> AccountUsage {
        // Some agents can report account quota before a session exists. The
        // probe has no project context and never creates or prompts a chat.
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let Ok(mut connection) = self.connect(&cwd).await else {
            return AccountUsage::Unavailable;
        };
        let reading = if advertises_quota(&connection.init) {
            read_acp(&connection.client).await
        } else {
            AccountUsage::Unsupported
        };
        let _ = connection.child.kill().await;
        reading
    }
}
