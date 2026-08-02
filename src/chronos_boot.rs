//! Bootstrap-side helpers for Chronos store selection.
//!
//! Complements [`crate::capability_authority_boot`] — same shape,
//! same "parse from the configuration JSON body, fall back
//! gracefully" posture. Kept in its own module so a future Chronos-
//! boot concern (retention policy, driver knobs, planner tuning)
//! has a natural landing spot.
//!
//! The bootstrap's Chronos wiring reads
//! [`load_chronos_storage_path`] to decide whether to construct a
//! [`wasmos_chronos::store_sqlite::SqliteStore`] rooted at an
//! operator-designated path or an
//! [`wasmos_chronos::store::InMemoryStore`]. The absent-key path
//! matches the pre-existing "in-memory" behaviour; the present-but-
//! broken path (bad file path / permission denied / sqlite refused
//! to open) logs a warning and still boots with the in-memory
//! store, matching the "degrade rather than fail hard" posture the
//! authority takes when its own genesis/enforce parse fails.

use crate::configuration::SystemConfiguration;

/// Extract the `chronos.storage_path` field from a configuration-
/// provider JSON body when present.
///
/// Returns `None` when:
/// - The configuration body is not `application/json`.
/// - The body is not parseable JSON.
/// - The `chronos.storage_path` key is absent.
/// - The key exists but is not a string.
///
/// Returns `Some(path)` when the key exists and is a non-empty
/// string. Empty strings collapse to `None` so an operator can
/// blank out the key (as opposed to unsetting it) without the
/// caller having to double-check.
///
/// JSON shape (informal):
///
/// ```json
/// { "chronos": { "storage_path": "/var/lib/wasmos/chronos.sqlite" } }
/// ```
#[must_use]
pub fn load_chronos_storage_path(cfg: &SystemConfiguration) -> Option<String> {
    if cfg.body_content_type != "application/json" {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&cfg.body).ok()?;
    let raw = value.get("chronos")?.get("storage_path")?.as_str()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configuration::SystemConfiguration;

    fn cfg_with_body(body: &str, content_type: &str) -> SystemConfiguration {
        SystemConfiguration {
            configuration_id: "test".into(),
            version: "1.0.0".into(),
            digest: "sha256:test".into(),
            body_content_type: content_type.into(),
            body: body.as_bytes().to_vec(),
            provenance: Vec::new(),
        }
    }

    #[test]
    fn returns_none_for_non_json_body() {
        let cfg = cfg_with_body("anything", "application/x-recovery");
        assert!(load_chronos_storage_path(&cfg).is_none());
    }

    #[test]
    fn returns_none_for_malformed_json() {
        let cfg = cfg_with_body("{not json", "application/json");
        assert!(load_chronos_storage_path(&cfg).is_none());
    }

    #[test]
    fn returns_none_when_key_absent() {
        let cfg = cfg_with_body(r#"{"metadata":{"profile":"default"}}"#, "application/json");
        assert!(load_chronos_storage_path(&cfg).is_none());
    }

    #[test]
    fn returns_none_when_value_not_string() {
        let cfg = cfg_with_body(
            r#"{"chronos":{"storage_path":42}}"#,
            "application/json",
        );
        assert!(load_chronos_storage_path(&cfg).is_none());
    }

    #[test]
    fn returns_none_when_value_empty_string() {
        let cfg = cfg_with_body(
            r#"{"chronos":{"storage_path":"   "}}"#,
            "application/json",
        );
        assert!(load_chronos_storage_path(&cfg).is_none());
    }

    #[test]
    fn returns_some_when_key_present() {
        let cfg = cfg_with_body(
            r#"{"chronos":{"storage_path":"/tmp/chronos.sqlite"}}"#,
            "application/json",
        );
        assert_eq!(
            load_chronos_storage_path(&cfg).as_deref(),
            Some("/tmp/chronos.sqlite")
        );
    }
}
