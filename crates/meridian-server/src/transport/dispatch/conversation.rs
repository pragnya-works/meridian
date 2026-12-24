use super::to_value;
use crate::Runtime;
use crate::input::{CreateThreadInput, DispatchMessageInput, UpdateThreadInput};
use crate::transport::requests::{
    EventsAfterInput, MessageSearchInput, SteerMessageInput, SubAgentInput, SubAgentMessageInput,
    ThreadGetInput, WithAttachments, decode_submission,
};
use crate::transport::wire::WireError;
use meridian_core::search::MAX_QUERY_BYTES;
use serde_json::Value;

pub(super) async fn dispatch_conversation(
    runtime: &Runtime,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    match method {
        "sub-agent.stop" => {
            let input: SubAgentInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .stop_sub_agent(input.thread_id, input.item_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "sub-agent.message" => {
            let input: SubAgentMessageInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .message_sub_agent(input.thread_id, input.item_id, input.message_id, input.text)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "thread.create" | "thread.create-with-attachments" => {
            let input: WithAttachments<CreateThreadInput> = decode_submission(params)?;
            let accepted = runtime
                .create_thread_with_attachments(input.input, input.attachments)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "thread.get" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let state = runtime
                .load_thread(input.thread_id)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(state).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "thread.update" => {
            let input: UpdateThreadInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .update_thread(input)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "thread.archive" | "thread.unarchive" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .set_thread_archived(input.thread_id, method == "thread.archive")
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "thread.delete" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .delete_thread(input.thread_id)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "message.search" => {
            let input: MessageSearchInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            if input.query.len() > MAX_QUERY_BYTES {
                return Err(WireError {
                    code: -32602,
                    message: format!("a search takes at most {MAX_QUERY_BYTES} bytes"),
                });
            }
            to_value(
                runtime
                    .search_messages(&input.query, input.limit)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "thread.list" => {
            let threads = runtime.list_threads().await.map_err(WireError::internal)?;
            serde_json::to_value(threads).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "message.dispatch" | "message.dispatch-with-attachments" => {
            let input: WithAttachments<DispatchMessageInput> = decode_submission(params)?;
            let accepted = runtime
                .dispatch_message_with_attachments(input.input, None, input.attachments)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "message.steer" | "message.steer-with-attachments" => {
            let input: WithAttachments<SteerMessageInput> = decode_submission(params)?;
            let accepted = runtime
                .dispatch_message_with_attachments(
                    input.input.message,
                    Some(input.input.target_run_id),
                    input.attachments,
                )
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "events.after" => {
            let input: EventsAfterInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let events = runtime
                .events_after(input.after_sequence, input.limit)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(events).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
