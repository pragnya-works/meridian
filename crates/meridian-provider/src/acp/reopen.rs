use super::AcpSession;
use super::children::session_meta;
use super::launch::LaunchProfile;
use super::settings::settle;
use crate::ProviderError;
use crate::continuity::{Holds, SessionMemory};
use meridian_core::handoff::{SessionCut, SessionFork};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

const LOAD_TIMEOUT: Duration = Duration::from_secs(60);

impl LaunchProfile {
    pub(super) async fn open_session(
        self: &Arc<Self>,
        cwd: String,
        mcp_servers: Value,
        resume: Option<(String, Holds)>,
        fork: Option<&SessionFork>,
    ) -> Result<AcpSession, ProviderError> {
        let mut session = self.launch(cwd.clone(), mcp_servers.clone()).await?;
        let cut = fork.and_then(|source| match &source.cut {
            SessionCut::Before(cursor) => Some((source.session_id.as_str(), cursor.as_str())),
            SessionCut::Through(_) => None,
        });
        if let Some((id, cursor)) = cut
            && session.forks_sessions
        {
            match self.fork_session(&mut session.inner, id, cursor).await {
                Ok(()) => return Ok(session.inner),
                Err(error) => {
                    tracing::warn!(%error, "ACP session/fork failed; starting a new session");
                    let _ = session.inner.child.lock().await.kill().await;
                    session = self.launch(cwd, mcp_servers).await?;
                }
            }
        } else if let Some((id, holds)) = resume
            && session.loads_sessions
        {
            match self.load_session(&mut session.inner, &id, holds).await {
                Ok(()) => return Ok(session.inner),
                Err(error) => {
                    tracing::warn!(%error, "ACP session/load failed; starting a new session");
                    let _ = session.inner.child.lock().await.kill().await;
                    session = self.launch(cwd, mcp_servers).await?;
                }
            }
        }
        self.create_session(session).await
    }

    async fn fork_session(
        &self,
        session: &mut AcpSession,
        source: &str,
        cursor: &str,
    ) -> Result<(), ProviderError> {
        let fork = session.client.session_fork(
            source,
            cursor,
            &session.cwd,
            session.mcp_servers.clone(),
            session.meta(session_meta()),
        );
        let forked = tokio::time::timeout(LOAD_TIMEOUT, fork)
            .await
            .map_err(|_| session.failure("session/fork failed", "timed out"))?
            .map_err(|error| session.failure("session/fork failed", error))?;
        if forked.session_id.is_empty() || forked.session_id == source {
            return Err(session.failure("session/fork failed", "no new session"));
        }
        session.session_id = forked.session_id;
        session.memory = SessionMemory::new(Holds::Reopened);
        session.live.update(&session.session_id, |discovery| {
            discovery.chosen = true;
            discovery.apply_session(&forked.result, forked.seq)
        });
        settle(&session.live, &session.session_id).await;
        Ok(())
    }

    async fn load_session(
        &self,
        session: &mut AcpSession,
        id: &str,
        holds: Holds,
    ) -> Result<(), ProviderError> {
        session.live.update(id, |discovery| {
            discovery.chosen = true;
            false
        });
        let load = session.client.session_load(
            id,
            &session.cwd,
            session.mcp_servers.clone(),
            session.meta(session_meta()),
        );
        let mut loaded = tokio::time::timeout(LOAD_TIMEOUT, load)
            .await
            .map_err(|_| session.failure("session/load failed", "timed out"))?
            .map_err(|error| session.failure("session/load failed", error))?;
        if let Some(grok) = &session.grok {
            grok.session_opened(&mut loaded.value);
        }
        session.session_id = id.to_owned();
        session.memory = SessionMemory::new(holds);
        session.live.update(id, |discovery| {
            discovery.apply_session(&loaded.value, loaded.seq)
        });
        settle(&session.live, &session.session_id).await;
        if let Some(grok) = &session.grok {
            grok.listen();
        }
        Ok(())
    }
}
