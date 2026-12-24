use super::ProviderError;
use super::driver::{ModelOption, ProviderCapabilities, ProviderDescriptor, ProviderDriver};
use super::event::{AssistantStream, ProviderEvent};
use super::request::{IsolatedPrompt, OutputLimit, ProviderTurnRequest};
use async_trait::async_trait;
use meridian_core::ids::MessageId;
use meridian_core::orchestration::TerminalRunStatus;
use std::time::Instant;
use tokio::sync::mpsc;

pub struct ReplayProvider {
    pub(super) instance_id: String,
}

impl Default for ReplayProvider {
    fn default() -> Self {
        Self {
            instance_id: "replay".to_owned(),
        }
    }
}

impl ReplayProvider {
    pub fn with_instance_id(instance_id: impl Into<String>) -> Self {
        Self {
            instance_id: instance_id.into(),
        }
    }

    fn response_text(prompt: &str) -> String {
        format!("Replay response to: {prompt}")
    }

    fn draft(prompt: &str) -> String {
        let files = prompt
            .split("Changed files:\n")
            .nth(1)
            .and_then(|rest| rest.split("\n\nDiff:").next())
            .map(|files| {
                files
                    .lines()
                    .filter_map(|line| line.split_whitespace().last())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let subject = match files.as_slice() {
            [] => "Replay change".to_owned(),
            [only] => format!("Update {only}"),
            [first, rest @ ..] => format!("Update {first} and {} more", rest.len()),
        };
        format!("{subject}\n\nReplay draft covering {} files.", files.len())
    }
}

#[async_trait]
impl ProviderDriver for ReplayProvider {
    fn instance_id(&self) -> &str {
        &self.instance_id
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: self.instance_id.clone(),
            display_name: "Replay (offline)".to_owned(),
            driver: "replay".to_owned(),
            capabilities: ProviderCapabilities {
                interrupt: true,
                isolated_prompts: true,
                ..ProviderCapabilities::default()
            },
        }
    }

    async fn list_models(&self, _cwd: &str) -> Result<Vec<ModelOption>, ProviderError> {
        Ok(vec![ModelOption {
            id: "replay-small".to_owned(),
            name: "Replay small".to_owned(),
            ..ModelOption::default()
        }])
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let thread_id = request.thread.id;
        let run_id = request.run.id;
        events
            .send(ProviderEvent::TurnStarted {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;

        let message_id = MessageId::new();
        let response = Self::response_text(&request.prompt.text);
        let split = response.ceil_char_boundary(response.len().div_ceil(2));
        let mut stream = AssistantStream::default();
        for chunk in [&response[..split], &response[split..]] {
            if chunk.is_empty() {
                continue;
            }
            events
                .send(ProviderEvent::AssistantDelta {
                    thread_id: thread_id.clone(),
                    run_id: run_id.clone(),
                    message_id: message_id.clone(),
                    text: chunk.to_owned(),
                    stream_timing: Some(stream.record(Instant::now(), chunk.len())),
                })
                .await
                .map_err(|_| ProviderError::EventConsumerStopped)?;
        }

        events
            .send(ProviderEvent::TurnFinished {
                thread_id,
                run_id,
                status: TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| ProviderError::EventConsumerStopped)?;
        Ok(())
    }

    async fn answer_isolated_prompt(
        &self,
        request: IsolatedPrompt,
    ) -> Result<Option<String>, ProviderError> {
        if let OutputLimit::Bytes(_) = request.limit {
            return Ok(Some(Self::draft(&request.prompt)));
        }
        let arc_title = request
            .prompt
            .split("User request arc:\n")
            .nth(1)
            .and_then(|rest| rest.split("\n\nRecent conversation:").next())
            .and_then(|arc| {
                arc.lines().rev().find_map(|line| {
                    let (number, text) = line.split_once('.')?;
                    number.trim().parse::<u32>().ok()?;
                    Some(text.trim())
                })
            });
        let first_title = request
            .prompt
            .split("First user request:\n")
            .nth(1)
            .and_then(|rest| rest.split("\n\nUser request arc:").next())
            .map(str::trim);
        let title = arc_title
            .or(first_title)
            .filter(|text| !text.is_empty())
            .map(|text| format!("Replay: {}", meridian_core::title::derive_title(text)))
            .unwrap_or_else(|| "Replay conversation".to_owned());
        Ok(Some(title))
    }
}
