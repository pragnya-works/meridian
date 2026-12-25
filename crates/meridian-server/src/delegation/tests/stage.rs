use super::super::*;
use super::request;
use crate::played::{Played, Prompted};
use meridian_core::ids::RunId;
use meridian_provider::{
    ProviderError, ProviderEvent, ProviderTurnRequest, SteerDelivery, SubAgentMessage,
};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

const LIMIT: Duration = Duration::from_secs(30);

pub(super) struct Stage {
    pub(super) delegation: Delegation,
    pub(super) played: Arc<Played>,
    prompts: mpsc::UnboundedReceiver<Prompted>,
    _shutdown: watch::Sender<()>,
}

impl Stage {
    pub(super) async fn new() -> Self {
        let (played, prompts) = Played::new();
        let relay = RelayCommand {
            program: "relay".to_owned(),
            args: vec!["--quiet".to_owned()],
        };
        let (shutdown, ended) = watch::channel(());
        let mut providers = ProviderRegistry::default();
        providers.register(played.clone());
        providers.register(played.another("other"));
        let delegation = Delegation::start(Arc::new(providers), relay, ended)
            .await
            .unwrap();
        Self {
            delegation,
            played,
            prompts,
            _shutdown: shutdown,
        }
    }

    pub(super) async fn prompted(&mut self) -> Prompted {
        timeout(LIMIT, self.prompts.recv()).await.unwrap().unwrap()
    }

    pub(super) async fn begin(&mut self) -> (Running, Prompted) {
        self.begin_with(request()).await
    }

    pub(super) async fn begin_with(&mut self, request: ProviderTurnRequest) -> (Running, Prompted) {
        let (sender, events) = mpsc::channel(256);
        let driver = self.delegation.wrap(self.played.clone());
        let running = Running {
            thread_id: request.thread.id.clone(),
            run_id: request.run.id.clone(),
            holder: Holder::of(&request.thread.id, self.played.as_ref()),
            driver: driver.clone(),
            events,
            turn: tokio::spawn(async move { driver.start_turn(request, sender).await }),
        };
        let prompted = self.prompted().await;
        (running, prompted)
    }

    pub(super) async fn delegate(&self, holder: &Holder, task: &str) -> Result<String, String> {
        self.call(holder, json!({"task": task})).await
    }

    pub(super) async fn call(&self, holder: &Holder, task: Value) -> Result<String, String> {
        calls::call(&self.delegation, holder, "delegate_task", &task).await
    }
}

pub(super) struct Running {
    thread_id: ThreadId,
    run_id: RunId,
    pub(super) holder: Holder,
    driver: Arc<dyn ProviderDriver>,
    events: mpsc::Receiver<ProviderEvent>,
    turn: tokio::task::JoinHandle<Result<(), ProviderError>>,
}

impl Running {
    pub(super) async fn row(&mut self, wanted: &str) -> TurnItemId {
        timeout(LIMIT, async {
            loop {
                if let ProviderEvent::TurnItemUpdate { item_id, title, .. } =
                    self.events.recv().await.unwrap()
                    && title.as_deref() == Some(wanted)
                {
                    return item_id;
                }
            }
        })
        .await
        .unwrap()
    }

    pub(super) async fn told(&self, launch: &TurnItemId) -> SteerDelivery {
        let message = SubAgentMessage {
            id: &TurnItemId::new(),
            text: "use blue",
        };
        let told = self
            .driver
            .message_sub_agent(&self.thread_id, &self.run_id, launch, message);
        timeout(LIMIT, told).await.unwrap().unwrap()
    }

    pub(super) async fn stopped(&self, launch: &TurnItemId) -> SteerDelivery {
        let stopped = self
            .driver
            .stop_sub_agent(&self.thread_id, &self.run_id, launch);
        timeout(LIMIT, stopped).await.unwrap().unwrap()
    }

    pub(super) async fn ended(&mut self) -> Result<(), ProviderError> {
        timeout(LIMIT, &mut self.turn).await.unwrap().unwrap()
    }
}
