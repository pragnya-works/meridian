use crate::Runtime;
use crate::transport::dispatch::reply;
use crate::transport::requests::decode;
use crate::transport::wire::WireError;
use serde_json::Value;

pub(super) async fn dispatch_terminal(
    runtime: &Runtime,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    match method {
        "terminal.open" => {
            reply(
                decode(params),
                |input: crate::terminal::TerminalOpenInput| runtime.open_terminal(input),
            )
            .await
        }
        "terminal.input" => {
            let input: crate::terminal::TerminalInput = decode(params)?;
            runtime.terminal_input(input).map_err(WireError::internal)?;
            Ok(Value::Bool(true))
        }
        "terminal.resize" => {
            let input: crate::terminal::TerminalResizeInput = decode(params)?;
            runtime
                .resize_terminal(input)
                .map_err(WireError::internal)?;
            Ok(Value::Bool(true))
        }
        "terminal.close" => {
            let input: crate::terminal::TerminalCloseInput = decode(params)?;
            runtime.close_terminal(input.thread_id);
            Ok(Value::Bool(true))
        }
        _ => Err(WireError::method_not_found(method)),
    }
}
