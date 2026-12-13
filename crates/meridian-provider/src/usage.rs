//! Point-in-time account quota readings. Session context and token counters use
//! their own protocol and never supply values for these meters.

use meridian_acp::{AcpClient, AcpError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "pools", rename_all = "snake_case")]
pub enum AccountUsage {
    Reported(Vec<UsagePool>),
    Unsupported,
    NoData,
    SignInRequired,
    Unavailable,
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsagePool {
    pub label: String,
    pub description: Option<String>,
    pub state: Option<String>,
    pub meters: Vec<UsageMeter>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageMeter {
    pub label: Option<String>,
    pub window: Option<String>,
    pub reset: Option<UsageReset>,
    pub used_percent: Option<String>,
    // Codex reports spend and credit balances as decimal strings.
    pub used: Option<String>,
    pub limit: Option<String>,
    pub remaining: Option<String>,
    pub unit: Option<String>,
    pub status: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsageReset {
    UnixSeconds(i64),
    Rfc3339(String),
}

impl AccountUsage {
    fn from_pools(pools: Vec<UsagePool>) -> Self {
        if pools.is_empty() {
            Self::NoData
        } else {
            Self::Reported(pools)
        }
    }
}

// Check the wire budget before allocating a second representation. Reject
// oversized snapshots in full so a missing pool cannot look like no limit.
const MAX_POOLS: usize = 128;
const MAX_METERS: usize = 256;
const MAX_SNAPSHOT_BYTES: usize = 256 * 1024;

pub(super) async fn read_acp(client: &AcpClient) -> AccountUsage {
    match client
        .request_raw_json("quota/status", json!({}), MAX_SNAPSHOT_BYTES)
        .await
    {
        Ok(value) => acp_usage(&value),
        Err(AcpError::JsonRpc(-32000, _)) if client.close_reason().is_none() => {
            AccountUsage::SignInRequired
        }
        Err(AcpError::JsonRpc(-32601, _)) => AccountUsage::Unsupported,
        Err(_) => AccountUsage::Unavailable,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcpPool<'a> {
    pool_id: String,
    label: Option<String>,
    description: Option<String>,
    state: Option<String>,
    #[serde(borrow)]
    meters: Vec<AcpMeter<'a>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcpMeter<'a> {
    meter_id: String,
    label: Option<String>,
    window: Option<String>,
    resets_at: Option<String>,
    #[serde(borrow)]
    used_percent: Option<&'a RawValue>,
    #[serde(borrow)]
    used: Option<&'a RawValue>,
    #[serde(borrow)]
    limit: Option<&'a RawValue>,
    #[serde(borrow)]
    remaining: Option<&'a RawValue>,
    unit: Option<String>,
    status: Option<String>,
}

fn acp_usage(value: &str) -> AccountUsage {
    #[derive(Deserialize)]
    struct Snapshot<'a> {
        #[serde(borrow)]
        pools: Vec<AcpPool<'a>>,
    }

    let Ok(Snapshot { pools }) = serde_json::from_str(value) else {
        return AccountUsage::Unavailable;
    };
    if pools.len() > MAX_POOLS
        || pools.iter().map(|pool| pool.meters.len()).sum::<usize>() > MAX_METERS
    {
        return AccountUsage::Unavailable;
    }
    let parsed: Option<Vec<_>> = pools.into_iter().map(AcpPool::into_usage).collect();
    parsed.map_or(AccountUsage::Unavailable, AccountUsage::from_pools)
}

impl AcpPool<'_> {
    fn into_usage(self) -> Option<UsagePool> {
        let id = plain_text(&self.pool_id)?;
        Some(UsagePool {
            label: self.label.as_deref().and_then(plain_text).unwrap_or(id),
            description: self.description.as_deref().and_then(plain_text),
            state: self.state.as_deref().and_then(plain_text),
            meters: self
                .meters
                .into_iter()
                .map(AcpMeter::into_usage)
                .collect::<Option<_>>()?,
        })
    }
}

impl AcpMeter<'_> {
    fn into_usage(self) -> Option<UsageMeter> {
        plain_text(&self.meter_id)?;
        Some(UsageMeter {
            label: self.label.as_deref().and_then(plain_text),
            window: self.window.as_deref().and_then(plain_text),
            reset: self
                .resets_at
                .as_deref()
                .and_then(plain_text)
                .map(UsageReset::Rfc3339),
            used_percent: raw_amount(self.used_percent).filter(|value| !value.starts_with('-')),
            used: raw_amount(self.used),
            limit: raw_amount(self.limit),
            remaining: raw_amount(self.remaining),
            unit: self.unit.as_deref().and_then(plain_text),
            status: self.status.as_deref().and_then(plain_text),
        })
    }
}

fn raw_amount(value: Option<&RawValue>) -> Option<String> {
    let number = value?.get();
    // RawValue has already checked JSON syntax. Only JSON numbers start
    // with a digit or minus sign, so quoted amounts and booleans are rejected.
    let first = *number.as_bytes().first()?;
    (number.len() <= 64 && (first.is_ascii_digit() || first == b'-')).then(|| number.to_owned())
}

pub(super) fn codex_usage(value: &Value) -> AccountUsage {
    let Some(legacy) = value.get("rateLimits").filter(|value| value.is_object()) else {
        return AccountUsage::Unavailable;
    };
    let mut pools = Vec::new();
    match value.get("rateLimitsByLimitId") {
        None | Some(Value::Null) => pools.extend(codex_pool(None, legacy)),
        Some(Value::Object(buckets)) if buckets.is_empty() => {
            pools.extend(codex_pool(None, legacy))
        }
        Some(Value::Object(buckets)) if buckets.len() <= MAX_POOLS => {
            pools.extend(
                buckets
                    .iter()
                    .filter_map(|(id, row)| codex_pool(Some(id), row)),
            );
        }
        _ => return AccountUsage::Unavailable,
    }
    // Credits in the legacy snapshot are account-wide, even when mirrored
    // in several metered buckets.
    pools.extend(codex_balance(legacy));
    AccountUsage::from_pools(pools)
}

fn codex_pool(id: Option<&str>, value: &Value) -> Option<UsagePool> {
    let mut meters: Vec<_> = ["primary", "secondary"]
        .into_iter()
        .filter_map(|key| codex_window(&value[key]))
        .collect();
    meters.extend(codex_spend(&value["individualLimit"]));
    if meters.is_empty() {
        return None;
    }
    Some(UsagePool {
        label: text(&value["limitName"])
            .or_else(|| id.filter(|id| *id != "codex").and_then(plain_text))
            .unwrap_or_else(|| "Plan usage".to_owned()),
        description: None,
        state: None,
        meters,
    })
}

fn codex_window(value: &Value) -> Option<UsageMeter> {
    // Codex requires usedPercent for each RateLimitWindow. A duration or
    // reset on its own does not establish a quota reading.
    let used_percent = value["usedPercent"].as_u64()?.to_string();
    let window = value["windowDurationMins"]
        .as_u64()
        .filter(|&minutes| minutes > 0)
        .map(|minutes| match minutes {
            10_080 => "P7D".into(),
            n if n.is_multiple_of(60) => format!("PT{}H", n / 60),
            n => format!("PT{n}M"),
        });
    Some(UsageMeter {
        window,
        reset: unix_reset(&value["resetsAt"]),
        used_percent: Some(used_percent),
        ..UsageMeter::default()
    })
}

fn codex_spend(value: &Value) -> Option<UsageMeter> {
    let used = decimal_amount(&value["used"])?;
    let limit = match value["limit"].as_str() {
        Some("unlimited") => None,
        _ => Some(decimal_amount(&value["limit"])?),
    };
    Some(UsageMeter {
        label: Some("Individual spend".into()),
        used: Some(used),
        limit,
        unit: match value["unit"].as_str() {
            Some("usd") => Some("USD".into()),
            Some("credit") | None => Some("credits".into()),
            _ => text(&value["unit"]),
        },
        reset: unix_reset(&value["resetsAt"]),
        ..UsageMeter::default()
    })
}

fn codex_balance(value: &Value) -> Option<UsagePool> {
    let credits = &value["credits"];
    if credits["unlimited"].as_bool() != Some(false) {
        return None;
    }
    Some(UsagePool {
        label: "Credits".into(),
        description: None,
        state: None,
        meters: vec![UsageMeter {
            label: Some("Credit balance".into()),
            remaining: Some(decimal_amount(&credits["balance"])?),
            unit: Some("credits".into()),
            ..UsageMeter::default()
        }],
    })
}

fn unix_reset(value: &Value) -> Option<UsageReset> {
    value
        .as_i64()
        .filter(|&seconds| seconds > 0)
        .map(UsageReset::UnixSeconds)
}

fn decimal_amount(value: &Value) -> Option<String> {
    let amount = value.as_str()?;
    let digits = amount.strip_prefix('-').unwrap_or(amount);
    let (integer, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    (amount.len() <= 64
        && !integer.is_empty()
        && !fraction.is_empty()
        && integer
            .bytes()
            .chain(fraction.bytes())
            .all(|byte| byte.is_ascii_digit()))
    .then(|| amount.to_owned())
}

fn text(value: &Value) -> Option<String> {
    value.as_str().and_then(plain_text)
}

fn plain_text(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_ignores_incomplete_quota_records() {
        let snapshot = json!({
            "rateLimits": {
                "primary": {"windowDurationMins": 1440},
                "secondary": {},
                "individualLimit": {"used": "12.4", "resetsAt": 4102444800_i64}
            }
        });
        assert_eq!(codex_usage(&snapshot), AccountUsage::NoData);
    }

    #[test]
    fn codex_keeps_a_reading_with_an_unspecified_duration_unspecified() {
        let snapshot = json!({
            "rateLimits": {
                "primary": {"usedPercent": 0},
                "secondary": null
            }
        });
        assert_eq!(
            codex_usage(&snapshot),
            AccountUsage::Reported(vec![UsagePool {
                label: "Plan usage".into(),
                description: None,
                state: None,
                meters: vec![UsageMeter {
                    used_percent: Some("0".into()),
                    ..UsageMeter::default()
                }]
            }])
        );
    }
}
