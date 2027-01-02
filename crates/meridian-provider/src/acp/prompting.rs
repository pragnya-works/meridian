use super::child_control::Ending;
use super::children::Children;
use super::subagents::Subagents;
use super::turn::TurnState;
use super::wire::stop_status;
use super::{AcpProvider, AcpSession, ActiveTurn, STEER_METHOD, STEER_TIMEOUT, TurnGuard, grok};
use crate::ProviderError;
use crate::approvals::Approvals;
use crate::continuity::{Binding, with_preamble};
use crate::driver::SteerDelivery;
use crate::event::ProviderEvent;
use crate::inbox::Inbox;
use crate::request::{ProviderAttachment, ProviderTurnRequest};
use crate::user_input::InputRequests;
use meridian_acp::{AcpClient, AcpError, PendingRequest};
use meridian_core::domain::InteractionMode;
use meridian_core::orchestration::TerminalRunStatus;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use tokio::sync::{mpsc, watch};

pub(super) async fn prompt_blocks(
    session: &AcpSession,
    text: &str,
    attachments: &[ProviderAttachment],
) -> Result<(Value, usize), ProviderError> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut prompt = vec![json!({
        "type": "text", "text": crate::prompt_text(text, attachments),
    })];
    let mut native_image_bytes = 0;
    if session.images {
        for attachment in attachments.iter().filter(|file| file.native_image()) {
            if native_image_bytes + attachment.metadata.size > 8 * 1024 * 1024 {
                continue;
            }
            let bytes = tokio::fs::read(&attachment.path)
                .await
                .map_err(|_| ProviderError::Runtime("Could not read the attached image.".into()))?;
            native_image_bytes += bytes.len();
            prompt.push(json!({
                "type": "image",
                "mimeType": attachment.metadata.media_type,
                "data": STANDARD.encode(bytes),
            }));
        }
    }
    Ok((Value::Array(prompt), native_image_bytes))
}

impl AcpSession {
    async fn send_prompt(&self, prompt: Value) -> Result<PendingRequest, AcpError> {
        if self.grok.is_some() {
            grok::require_approvals(&self.client).await?;
        }
        self.client
            .start_ordered_prompt(&self.session_id, prompt)
            .await
    }
}

async fn stopped(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|stopped| *stopped).await;
}

pub(super) async fn native_steer(
    client: &AcpClient,
    session_id: &str,
    prompt: Value,
) -> Result<SteerDelivery, ProviderError> {
    let params = json!({
        "sessionId": session_id,
        "prompt": prompt,
        "_meta": { "steering": { "idleBehavior": "promptRequired" } },
    });
    match tokio::time::timeout(STEER_TIMEOUT, client.request(STEER_METHOD, params)).await {
        Ok(Ok(result)) => match result.get("outcome").and_then(Value::as_str) {
            Some("injected" | "startedNewTurn") => Ok(SteerDelivery::Accepted),
            Some("promptRequired" | "failed") => Ok(SteerDelivery::Unavailable),
            other => Err(ProviderError::Runtime(format!(
                "The agent answered the steering message with an unknown outcome: {}",
                other.unwrap_or("none")
            ))),
        },
        Ok(Err(AcpError::JsonRpc(-32601 | -32602, _))) => Ok(SteerDelivery::Unavailable),
        _ => Err(ProviderError::Runtime(
            "The agent did not confirm whether it received the steering message.".into(),
        )),
    }
}

impl AcpProvider {
    pub(super) async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), ProviderError> {
        let session = self.session_for(&request).await?;
        let _turn_lock = session.turn_lock.lock().await;
        session.profile.apply_settings(&session, &request).await?;
        let (turn_tx, turn_rx) = mpsc::unbounded_channel();
        let mut inbox = Inbox::new(turn_rx, session.client.clone());
        *session.sink.lock().expect("ACP sink mutex poisoned") = Some(turn_tx);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (steer_tx, mut steer_rx) = mpsc::unbounded_channel();
        let (children_tx, mut child_requests) = mpsc::unbounded_channel();
        *session.active.lock().expect("ACP turn mutex poisoned") = Some(ActiveTurn {
            run_id: request.run.id.clone(),
            cancel: cancel_tx,
            steer: steer_tx,
            children: children_tx,
        });
        let _guard = TurnGuard(session.clone());

        let preamble = session
            .memory
            .preamble(&request.conversation, &request.prompt.text);
        let mut turn = TurnState {
            binding: Binding::new(&request.thread.id, &request.run.id, &preamble),
            session: session.clone(),
            input: InputRequests::new(&request, events.clone(), cancel_rx.clone()),
            events: events.clone(),
            thread_id: request.thread.id.clone(),
            run_id: request.run.id.clone(),
            runtime_mode: request.thread.runtime_mode.clone(),
            workspace_root: PathBuf::from(&session.cwd),
            attachment_paths: request
                .attachments
                .iter()
                .map(|file| &file.path)
                .chain(&request.conversation.files)
                .cloned()
                .collect(),
            approvals: Approvals::new(&request, events.clone(), cancel_rx.clone()),
            cancel: cancel_rx,
            message: None,
            message_source: None,
            reasoning: None,
            plan: None,
            tools: HashMap::new(),
            subagents: Subagents::default(),
            children: Children::of(
                &session
                    .children
                    .lock()
                    .expect("ACP children mutex poisoned"),
            ),
            question_tools: Default::default(),
            resend: None,
            cancelled_for_steer: false,
            planning: request.thread.interaction_mode == InteractionMode::Plan,
            replying: false,
            retry: None,
            usage: None,
        };
        let text = with_preamble(preamble.text, &request.prompt.text);
        let (prompt, native_image_bytes) =
            prompt_blocks(&session, &text, &request.attachments).await?;
        let prompt = session.send_prompt(prompt).await.map_err(|error| {
            if native_image_bytes != 0 {
                ProviderError::Runtime("Could not send the message and images to the agent.".into())
            } else {
                session.failure("session/prompt failed", error)
            }
        })?;
        turn.emit(ProviderEvent::TurnStarted {
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
        })
        .await?;
        if let Some(grok) = &session.grok {
            turn.emit_late_reply(grok).await?;
        }

        let mut prompt_future = Box::pin(prompt.response());
        let mut outcome = None;
        let mut cancelled = turn.cancel.clone();
        let mut ending = Ending::default();
        let mut steered = false;
        let result = loop {
            if let Some(result) = outcome.take() {
                if turn.ends(&mut ending, &result).await {
                    while let Some(event) = inbox.try_recv() {
                        turn.handle(event).await?;
                    }
                    break result;
                }
                outcome = Some(result);
            }
            let deadline = turn
                .resend
                .as_ref()
                .map_or_else(tokio::time::Instant::now, |(_, deadline)| *deadline);
            let wake = turn.children.wake.due();
            let ask_parent = outcome.is_some() && wake.is_some() && !turn.children.any_running();
            let result = tokio::select! {
                biased;
                Some(event) = inbox.recv() => {
                    turn.handle(event).await?;
                    continue;
                }
                result = &mut prompt_future, if outcome.is_none() => result,
                Some(steer) = steer_rx.recv() => {
                    turn.forget_stops();
                    if outcome.is_none() {
                        turn.steer(steer).await?;
                    } else {
                        let next = session
                            .send_prompt(steer.prompt)
                            .await
                            .map_err(|error| session.failure("session/prompt failed", error))?;
                        let _ = steer.reply.send(Ok(SteerDelivery::Accepted));
                        prompt_future = Box::pin(next.response());
                        outcome = None;
                        turn.message = None;
                    }
                    continue;
                }
                Some(request) = child_requests.recv() => {
                    turn.on_child_request(request).await;
                    continue;
                }
                () = stopped(&mut cancelled), if !ending.cancelled => {
                    turn.end_children(&mut ending, outcome.is_some()).await;
                    continue;
                }
                () = tokio::time::sleep_until(wake.unwrap_or_else(tokio::time::Instant::now)),
                    if ask_parent =>
                {
                    turn.probe_wake().await;
                    continue;
                }
                () = ending.given_up(), if outcome.is_some() => continue,
                answer = turn.input.next() => {
                    turn.input.finish(&session.client, answer).await?;
                    continue;
                }
                _ = tokio::time::sleep_until(deadline), if turn.resend.is_some() => {
                    if let Some((steer, _)) = turn.resend.take() {
                        let _ = steer.reply.send(Ok(SteerDelivery::Unavailable));
                    }
                    continue;
                }
            };
            while let Some(event) = inbox.try_recv() {
                turn.handle(event).await?;
            }
            let Some((steer, _)) = turn.resend.take() else {
                outcome = Some(result);
                continue;
            };
            if *turn.cancel.borrow() || session.client.close_reason().is_some() {
                let _ = steer.reply.send(Ok(SteerDelivery::Unavailable));
                break result;
            }
            let next = session
                .send_prompt(steer.prompt)
                .await
                .map_err(|error| session.failure("session/prompt failed", error));
            match next {
                Ok(next) => {
                    let _ = steer.reply.send(Ok(SteerDelivery::Accepted));
                    turn.begin_prompt().await?;
                    prompt_future = Box::pin(next.response());
                    steered = true;
                }
                Err(error) => {
                    let _ = steer.reply.send(Ok(SteerDelivery::Unavailable));
                    return Err(error);
                }
            }
        };
        let answered = result.as_ref().is_ok_and(|result| {
            matches!(
                result.get("stopReason").and_then(Value::as_str),
                None | Some("end_turn" | "max_tokens" | "max_turn_requests")
            )
        });
        turn.end_grok_retry().await?;
        if session.grok.is_some() && *turn.cancel.borrow() {
            turn.input.cancel_all(&session.client).await?;
        }
        turn.binding
            .report(answered, &session.memory, &session.session_id, &turn.events)
            .await?;
        let interrupted = *turn.cancel.borrow();
        let (status, error) = match result {
            Ok(_) if interrupted && (ending.stopped_waiting || turn.children.busy()) => {
                (TerminalRunStatus::Interrupted, None)
            }
            Ok(result)
                if turn.cancelled_for_steer
                    && !interrupted
                    && result.get("stopReason").and_then(Value::as_str) == Some("cancelled") =>
            {
                (TerminalRunStatus::Completed, None)
            }
            Ok(result) => stop_status(
                result.get("stopReason").and_then(Value::as_str),
                interrupted,
            ),
            Err(_) if native_image_bytes != 0 && !steered => (
                TerminalRunStatus::Failed,
                Some("The agent could not process the message and images.".into()),
            ),
            Err(error) => {
                if session.client.close_reason().is_some() {
                    return Err(session.failure("agent exited during turn", error));
                }
                (
                    TerminalRunStatus::Failed,
                    Some(match session.failure("session/prompt failed", error) {
                        ProviderError::Runtime(message) => message,
                        other => other.to_string(),
                    }),
                )
            }
        };
        turn.emit(ProviderEvent::TurnFinished {
            thread_id: turn.thread_id.clone(),
            run_id: turn.run_id.clone(),
            status,
            error,
        })
        .await
    }
}
