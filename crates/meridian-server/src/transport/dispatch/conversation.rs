use crate::Runtime;
use crate::input::{CreateThreadInput, DispatchMessageInput, UpdateThreadInput};
use crate::transport::dispatch::{answer, reply};
use crate::transport::requests::{
    EventsAfterInput, MessageSearchInput, SteerMessageInput, SubAgentInput, SubAgentMessageInput,
    ThreadForkInput, ThreadGetInput, ThreadRewindInput, ThreadUndoRewindInput, WithAttachments,
    decode, decode_submission,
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
            reply(decode(params), |input: SubAgentInput| {
                runtime.stop_sub_agent(input.thread_id, input.item_id)
            })
            .await
        }
        "sub-agent.message" => {
            reply(decode(params), |input: SubAgentMessageInput| {
                runtime.message_sub_agent(
                    input.thread_id,
                    input.item_id,
                    input.message_id,
                    input.text,
                )
            })
            .await
        }
        "thread.create" | "thread.create-with-attachments" => {
            reply(
                decode_submission(params),
                |input: WithAttachments<CreateThreadInput>| {
                    runtime.create_thread_with_attachments(input.input, input.attachments)
                },
            )
            .await
        }
        "thread.get" => {
            reply(decode(params), |input: ThreadGetInput| {
                runtime.load_thread(input.thread_id)
            })
            .await
        }
        "thread.update" => {
            reply(decode(params), |input: UpdateThreadInput| {
                runtime.update_thread(input)
            })
            .await
        }
        "thread.archive" | "thread.unarchive" => {
            reply(decode(params), |input: ThreadGetInput| {
                runtime.set_thread_archived(input.thread_id, method == "thread.archive")
            })
            .await
        }
        "thread.fork" => {
            reply(decode(params), |input: ThreadForkInput| {
                runtime.fork_thread(input.thread_id, input.fork_id, input.point)
            })
            .await
        }
        "thread.rewind" => {
            reply(decode(params), |input: ThreadRewindInput| {
                runtime.rewind_thread(input.thread_id, input.run_id, input.files)
            })
            .await
        }
        "thread.undo-rewind" => {
            reply(decode(params), |input: ThreadUndoRewindInput| {
                runtime.undo_rewind(input.thread_id, input.rewind_id)
            })
            .await
        }
        "thread.delete" => {
            reply(decode(params), |input: ThreadGetInput| {
                runtime.delete_thread(input.thread_id)
            })
            .await
        }
        "message.search" => {
            let input: MessageSearchInput = decode(params)?;
            if input.query.len() > MAX_QUERY_BYTES {
                return Err(WireError {
                    code: -32602,
                    message: format!("a search takes at most {MAX_QUERY_BYTES} bytes"),
                });
            }
            answer(runtime.search_messages(&input.query, input.limit)).await
        }
        "thread.list" => answer(runtime.list_threads()).await,
        "message.dispatch" | "message.dispatch-with-attachments" => {
            reply(
                decode_submission(params),
                |input: WithAttachments<DispatchMessageInput>| {
                    runtime.dispatch_message_with_attachments(input.input, None, input.attachments)
                },
            )
            .await
        }
        "message.steer" | "message.steer-with-attachments" => {
            reply(
                decode_submission(params),
                |input: WithAttachments<SteerMessageInput>| {
                    runtime.dispatch_message_with_attachments(
                        input.input.message,
                        Some(input.input.target_run_id),
                        input.attachments,
                    )
                },
            )
            .await
        }
        "events.after" => {
            reply(decode(params), |input: EventsAfterInput| {
                runtime.events_after(input.after_sequence, input.limit)
            })
            .await
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
