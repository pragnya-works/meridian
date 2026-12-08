//! The update manifest served at the feed URL, and the validation that
//! decides whether it describes a real release. Everything here is pure:
//! the same rules guard the publisher, the worker relay, and every client.

use crate::sign::{PublicKey, Signature};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use serde::Deserialize;

/// The most a manifest may ever weigh. It is a handful of small fields, so
/// a response past this cap is not a manifest.
pub const MANIFEST_LIMIT: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub build: u64,
    /// The semantic version inside the tag, without the `v` prefix.
    pub version: String,
    pub sha256: [u8; 32],
    pub bytes: u64,
    pub signature: Signature,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestRejection {
    Malformed(String),
    /// The manifest parses but carries no signature. Pre-key publishes are
    /// never actionable: a missing signature is not an error, it is just
    /// nothing to update to.
    Unsigned,
}

#[derive(Deserialize)]
struct RawManifest {
    tag: Option<String>,
    build: Option<u64>,
    sha256: Option<String>,
    bytes: Option<u64>,
    signature: Option<String>,
}

/// Parses and validates `v<major>.<minor>.<patch>-preview.<build>`.
/// Returns the semantic version and the build inside the tag.
pub fn parse_tag(tag: &str) -> Option<(&str, u64)> {
    let semver = tag.strip_prefix('v')?;
    let (semver, preview) = semver.split_once("-preview.")?;
    let mut parts = semver.split('.');
    let numeric = |part: &str| {
        !part.is_empty() && part.len() <= 5 && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    let valid = parts.next().is_some_and(numeric)
        && parts.next().is_some_and(numeric)
        && parts.next().is_some_and(numeric)
        && parts.next().is_none();
    if !valid {
        return None;
    }
    if preview.starts_with('0') || !preview.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let build: u64 = preview.parse().ok()?;
    (build >= 1).then_some((semver, build))
}

/// Folds a raw manifest into a release, or explains why it cannot be one.
pub fn validate(json: &[u8]) -> Result<Release, ManifestRejection> {
    if json.len() > MANIFEST_LIMIT {
        return Err(ManifestRejection::Malformed(
            "the manifest is too large".into(),
        ));
    }
    let raw: RawManifest = serde_json::from_slice(json).map_err(|error| {
        ManifestRejection::Malformed(format!("the manifest is not JSON: {error}"))
    })?;
    let malformed =
        |field: &str| ManifestRejection::Malformed(format!("the manifest has no valid {field}"));
    let tag = raw
        .tag
        .filter(|tag| !tag.is_empty())
        .ok_or_else(|| malformed("tag"))?;
    let Some((semver, tag_build)) = parse_tag(&tag) else {
        return Err(malformed("tag"));
    };
    let build = raw
        .build
        .filter(|build| *build >= 1)
        .ok_or_else(|| malformed("build"))?;
    if build != tag_build {
        return Err(ManifestRejection::Malformed(format!(
            "the tag {tag} does not end in build {build}"
        )));
    }
    if raw
        .sha256
        .as_deref()
        .is_none_or(|sha| sha.len() != 64 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err(malformed("sha256"));
    }
    let mut sha256 = [0; 32];
    hex::decode_to_slice(raw.sha256.as_deref().unwrap_or_default(), &mut sha256)
        .map_err(|_| malformed("sha256"))?;
    let bytes = raw
        .bytes
        .filter(|bytes| *bytes > 0)
        .ok_or_else(|| malformed("bytes"))?;
    let Some(signature) = raw
        .signature
        .as_deref()
        .filter(|signature| !signature.is_empty())
    else {
        return Err(ManifestRejection::Unsigned);
    };
    let decoded = BASE64
        .decode(signature)
        .map_err(|_| malformed("signature"))?;
    let signature: Signature = decoded.try_into().map_err(|_| malformed("signature"))?;
    Ok(Release {
        version: semver.to_owned(),
        tag,
        build,
        sha256,
        bytes,
        signature,
    })
}

pub fn encode_signature(signature: &Signature) -> String {
    BASE64.encode(signature)
}

pub fn decode_key(encoded: &str) -> Option<PublicKey> {
    BASE64.decode(encoded.trim()).ok()?.try_into().ok()
}

pub fn encode_key(key: &PublicKey) -> String {
    BASE64.encode(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_json(tag: &str, build: u64, sha256: &str, bytes: u64, signature: &str) -> String {
        format!(
            r#"{{"tag": "{tag}", "build": {build}, "sha256": "{sha256}", "bytes": {bytes}, "signature": "{signature}"}}"#
        )
    }

    fn valid_json() -> String {
        manifest_json(
            "v0.1.0-preview.42",
            42,
            &"a".repeat(64),
            30_000_000,
            &BASE64.encode([7; 64]),
        )
    }

    #[test]
    fn a_valid_manifest_becomes_a_release() {
        let release = validate(valid_json().as_bytes()).unwrap();
        assert_eq!(release.build, 42);
        assert_eq!(release.version, "0.1.0");
        assert_eq!(release.tag, "v0.1.0-preview.42");
        assert_eq!(release.sha256, [0xaa; 32]);
        assert_eq!(release.bytes, 30_000_000);
        assert_eq!(release.signature, [7; 64]);
    }

    #[test]
    fn tags_parse_strictly() {
        assert_eq!(parse_tag("v0.1.0-preview.1"), Some(("0.1.0", 1)));
        assert_eq!(
            parse_tag("v1.20.3-preview.99999999"),
            Some(("1.20.3", 99999999))
        );
        assert_eq!(
            parse_tag("v0.1.0-preview.123456789"),
            Some(("0.1.0", 123456789))
        );
        for bad in [
            "",
            "v0.1.0",
            "0.1.0-preview.4",
            "v0.1.0-preview.0",
            "v0.1.0-preview.04",
            "v0.1.0-preview.",
            "v0.1-preview.4",
            "v0.1.0.4-preview.4",
            "va.b.c-preview.4",
            "v0.1.0-preview.4extra",
            "v0.1.0-beta.4",
        ] {
            assert_eq!(parse_tag(bad), None, "{bad}");
        }
    }

    #[test]
    fn rejects_malformed_manifests() {
        for bad in [
            String::new(),
            "not json".into(),
            "{}".into(),
            "[]".into(),
            manifest_json(
                "../escape",
                42,
                &"a".repeat(64),
                1000,
                &BASE64.encode([7; 64]),
            ),
            manifest_json(
                "v0.1.0-preview.41",
                42,
                &"a".repeat(64),
                1000,
                &BASE64.encode([7; 64]),
            ),
            manifest_json(
                "v0.1.0-preview.42",
                0,
                &"a".repeat(64),
                1000,
                &BASE64.encode([7; 64]),
            ),
            manifest_json(
                "v0.1.0-preview.42",
                42,
                "short",
                1000,
                &BASE64.encode([7; 64]),
            ),
            manifest_json(
                "v0.1.0-preview.42",
                42,
                &"a".repeat(64),
                0,
                &BASE64.encode([7; 64]),
            ),
            manifest_json(
                "v0.1.0-preview.42",
                42,
                &"a".repeat(64),
                1000,
                "not base64!!!",
            ),
            manifest_json(
                "v0.1.0-preview.42",
                42,
                &"a".repeat(64),
                1000,
                &BASE64.encode([7; 32]),
            ),
        ] {
            assert!(
                matches!(
                    validate(bad.as_bytes()),
                    Err(ManifestRejection::Malformed(_))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn missing_signature_is_unsigned_not_malformed() {
        let json = format!(
            r#"{{"tag": "v0.1.0-preview.42", "build": 42, "sha256": "{}", "bytes": 1000}}"#,
            "a".repeat(64)
        );
        assert_eq!(validate(json.as_bytes()), Err(ManifestRejection::Unsigned));
    }

    #[test]
    fn oversized_input_is_rejected_before_parsing() {
        let huge = vec![b'{'; MANIFEST_LIMIT + 1];
        assert!(matches!(
            validate(&huge),
            Err(ManifestRejection::Malformed(_))
        ));
    }

    #[test]
    fn keys_round_trip_through_base64() {
        let key: PublicKey = [3; 32];
        assert_eq!(decode_key(&encode_key(&key)), Some(key));
        assert_eq!(decode_key("bogus"), None);
        assert_eq!(decode_key(&BASE64.encode([1; 16])), None);
    }
}
