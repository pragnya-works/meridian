use serde_json::Value;

pub(super) async fn issue_ticket(server_url: &str, master_token: &str) -> Result<String, String> {
    let response = reqwest::Client::new()
        .post(format!("{}/auth/tickets", normalize_http_url(server_url)))
        .bearer_auth(master_token)
        .send()
        .await
        .map_err(|error| format!("ticket request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("ticket request rejected: {error}"))?
        .json::<Value>()
        .await
        .map_err(|error| format!("ticket response invalid: {error}"))?;
    response["ticket"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "ticket response missing ticket".to_owned())
}

pub(super) fn encode(value: impl serde::Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

pub(super) fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| format!("invalid response payload: {error}"))
}

pub(crate) fn is_private_endpoint(url: &reqwest::Url) -> bool {
    matches!(url.scheme(), "https" | "wss")
        || (matches!(url.scheme(), "http" | "ws") && is_loopback(url))
}

pub(super) fn is_loopback(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    })
}

pub(crate) fn normalize_http_url(url: &str) -> String {
    let url = url.trim_end_matches('/');
    if let Some(rest) = url.strip_prefix("ws://") {
        format!("http://{rest}")
    } else if let Some(rest) = url.strip_prefix("wss://") {
        format!("https://{rest}")
    } else {
        url.to_owned()
    }
}

pub(super) fn normalize_ws_url(url: &str) -> String {
    let url = url.trim_end_matches('/');
    if let Some(rest) = url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else {
        url.to_owned()
    }
}
