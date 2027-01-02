use std::time::Duration;
use tokio::process::Child;

const EXIT_GRACE: Duration = Duration::from_secs(10);

pub(super) struct AgentProcess {
    child: Option<Child>,
    exits_on_eof: bool,
}

impl AgentProcess {
    pub fn new(child: Child) -> Self {
        Self {
            child: Some(child),
            exits_on_eof: false,
        }
    }

    pub fn gone() -> Self {
        Self {
            child: None,
            exits_on_eof: false,
        }
    }

    pub fn is_gone(&self) -> bool {
        self.child.is_none()
    }

    pub fn exits_on_eof(&mut self) {
        self.exits_on_eof = true;
    }

    pub async fn kill(&mut self) -> std::io::Result<()> {
        match self.child.take() {
            Some(mut child) => child.kill().await,
            None => Ok(()),
        }
    }
}

impl Drop for AgentProcess {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if !self.exits_on_eof {
            let _ = child.start_kill();
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if tokio::time::timeout(EXIT_GRACE, child.wait())
                    .await
                    .is_err()
                {
                    let _ = child.kill().await;
                }
            });
        }
    }
}
