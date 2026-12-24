use crate::Runtime;
use crate::transport::dispatch::{answer, reply};
use crate::transport::requests::{
    EditQueuedRunInput, PermissionResolveInput, RunInterruptInput, SteerQueuedRunInput,
    ThreadGetInput, UserInputResponse, decode, decode_answer,
};
use crate::transport::wire::WireError;
use serde_json::Value;

pub(super) async fn dispatch_runs(
    runtime: &Runtime,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    match method {
        "permission.resolve" => {
            reply(decode(params), |input: PermissionResolveInput| {
                runtime.resolve_permission(input.thread_id, input.request_id, input.decision)
            })
            .await
        }
        "user-input.resolve" => {
            let input = decode_answer(params)?;
            let answers = match input.response {
                UserInputResponse::Answer { answers } => Some(answers),
                UserInputResponse::Skip => None,
            };
            answer(runtime.resolve_user_input(input.thread_id, input.request_id, answers)).await
        }
        "run.interrupt" => {
            reply(decode(params), |input: RunInterruptInput| {
                runtime.interrupt_run(input.thread_id, input.run_id)
            })
            .await
        }
        "run.cancel-queued" => {
            reply(decode(params), |input: RunInterruptInput| {
                runtime.cancel_queued_run(input.thread_id, input.run_id)
            })
            .await
        }
        "queue.resume" => {
            reply(decode(params), |input: ThreadGetInput| {
                runtime.resume_queue(input.thread_id)
            })
            .await
        }
        "run.steer-queued" => {
            reply(decode(params), |input: SteerQueuedRunInput| {
                runtime.steer_queued_run(input.thread_id, input.run_id, input.target_run_id)
            })
            .await
        }
        "run.edit-queued" => {
            reply(decode(params), |input: EditQueuedRunInput| {
                runtime.edit_queued_run(input.thread_id, input.run_id, input.text)
            })
            .await
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
