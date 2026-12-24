use crate::Runtime;
use crate::transport::requests::{
    EditQueuedRunInput, PermissionResolveInput, RunInterruptInput, SteerQueuedRunInput,
    ThreadGetInput, UserInputResolveInput, UserInputResponse,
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
            let input: PermissionResolveInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let accepted = runtime
                .resolve_permission(input.thread_id, input.request_id, input.decision)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "user-input.resolve" => {
            let input: UserInputResolveInput =
                serde_json::from_value(params).map_err(|_| WireError {
                    code: -32602,
                    message: "Invalid question response.".into(),
                })?;
            let answers = match input.response {
                UserInputResponse::Answer { answers } => Some(answers),
                UserInputResponse::Skip => None,
            };
            let accepted = runtime
                .resolve_user_input(input.thread_id, input.request_id, answers)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "run.interrupt" | "run.cancel-queued" => {
            let input: RunInterruptInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let accepted = if method == "run.cancel-queued" {
                runtime
                    .cancel_queued_run(input.thread_id, input.run_id)
                    .await
            } else {
                runtime.interrupt_run(input.thread_id, input.run_id).await
            }
            .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "queue.resume" => {
            let input: ThreadGetInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let accepted = runtime
                .resume_queue(input.thread_id)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "run.steer-queued" => {
            let input: SteerQueuedRunInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let accepted = runtime
                .steer_queued_run(input.thread_id, input.run_id, input.target_run_id)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        "run.edit-queued" => {
            let input: EditQueuedRunInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            let accepted = runtime
                .edit_queued_run(input.thread_id, input.run_id, input.text)
                .await
                .map_err(WireError::internal)?;
            serde_json::to_value(accepted).map_err(|error| WireError {
                code: -32603,
                message: error.to_string(),
            })
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
