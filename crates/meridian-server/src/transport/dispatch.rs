mod changes;
mod conversation;
mod providers;
mod runs;
mod terminal;
mod workspace;

use super::wire::WireError;
use crate::Runtime;
use crate::error::RuntimeResult;
use changes::dispatch_changes;
use conversation::dispatch_conversation;
use providers::dispatch_providers;
use runs::dispatch_runs;
use serde::Serialize;
use serde_json::Value;
use terminal::dispatch_terminal;
use workspace::dispatch_workspace;

pub(super) async fn dispatch_request(
    runtime: &Runtime,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    let domain = method.split_once('.').map_or(method, |(domain, _)| domain);
    match domain {
        "project" | "workspace" => dispatch_workspace(runtime, method, params).await,
        "git" | "checkpoint" => dispatch_changes(runtime, method, params).await,
        "thread" | "message" | "sub-agent" | "events" => {
            dispatch_conversation(runtime, method, params).await
        }
        "run" | "queue" | "permission" | "user-input" => {
            dispatch_runs(runtime, method, params).await
        }
        "terminal" => dispatch_terminal(runtime, method, params).await,
        "provider" => dispatch_providers(runtime, method, params).await,
        _ => Err(WireError::method_not_found(method)),
    }
}

fn to_value(value: impl Serialize) -> Result<Value, WireError> {
    serde_json::to_value(value).map_err(|error| WireError {
        code: -32603,
        message: error.to_string(),
    })
}

async fn answer<O: Serialize>(
    result: impl Future<Output = RuntimeResult<O>>,
) -> Result<Value, WireError> {
    to_value(result.await.map_err(WireError::internal)?)
}

async fn reply<I, O, F>(
    input: Result<I, WireError>,
    run: impl FnOnce(I) -> F,
) -> Result<Value, WireError>
where
    O: Serialize,
    F: Future<Output = RuntimeResult<O>>,
{
    answer(run(input?)).await
}
