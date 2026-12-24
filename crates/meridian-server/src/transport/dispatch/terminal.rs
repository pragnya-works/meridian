use super::to_value;
use crate::Runtime;
use crate::transport::wire::WireError;
use serde_json::Value;

pub(super) async fn dispatch_terminal(
    runtime: &Runtime,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    match method {
        "terminal.open" => {
            let input: crate::terminal::TerminalOpenInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            to_value(
                runtime
                    .open_terminal(input)
                    .await
                    .map_err(WireError::internal)?,
            )
        }
        "terminal.input" => {
            let input: crate::terminal::TerminalInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            runtime.terminal_input(input).map_err(WireError::internal)?;
            Ok(Value::Bool(true))
        }
        "terminal.resize" => {
            let input: crate::terminal::TerminalResizeInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            runtime
                .resize_terminal(input)
                .map_err(WireError::internal)?;
            Ok(Value::Bool(true))
        }
        "terminal.close" => {
            let input: crate::terminal::TerminalCloseInput =
                serde_json::from_value(params).map_err(WireError::invalid_params)?;
            runtime.close_terminal(input.thread_id);
            Ok(Value::Bool(true))
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
