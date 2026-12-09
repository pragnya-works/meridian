use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

macro_rules! id_type {
    ($name:ident, $prefix:literal) => {
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new() -> Self {
                Self(format!("{}_{}", $prefix, Uuid::new_v4().simple()))
            }

            pub fn parse(value: impl Into<String>) -> Result<Self, InvalidIdError> {
                let value = value.into();
                if value.len() > 128 || !value.starts_with(concat!($prefix, "_")) {
                    return Err(InvalidIdError {
                        expected_prefix: $prefix,
                        value,
                    });
                }
                Ok(Self(value))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = InvalidIdError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::parse(value)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let value = String::deserialize(deserializer)?;
                Self::parse(value).map_err(D::Error::custom)
            }
        }
    };
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid id for prefix '{expected_prefix}': '{value}'")]
pub struct InvalidIdError {
    expected_prefix: &'static str,
    value: String,
}

id_type!(CheckpointId, "chk");
id_type!(CommandId, "cmd");
id_type!(EventId, "evt");
id_type!(GitOperationId, "gop");
id_type!(MessageId, "msg");
id_type!(NodeId, "node");
id_type!(ProjectId, "proj");
id_type!(ProviderSessionId, "psess");
id_type!(ProviderThreadId, "pthr");
id_type!(ProviderTurnId, "pturn");
id_type!(RunId, "run");
id_type!(RuntimeRequestId, "req");
id_type!(ThreadId, "thr");
id_type!(TurnItemId, "item");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_are_prefixed_and_unique() {
        let a = ThreadId::new();
        let b = ThreadId::new();
        assert_ne!(a, b);
        assert!(a.as_str().starts_with("thr_"));
    }

    #[test]
    fn ids_reject_wrong_prefix() {
        assert!(ThreadId::parse("run_abc").is_err());
        assert!(ThreadId::parse("thr_abc").is_ok());
    }
}
