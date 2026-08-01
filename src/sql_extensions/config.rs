//! Configuration-provider integration for WASM-authored SQL extensions.
//!
//! Stage 9c-2b — the "config lookup that actually flows" step.
//!
//! Stage 9c-2a's [`ExtensionConfig`] was a placeholder; the discovery
//! walk fed every extension `ExtensionConfig::default()` and the
//! [`SqlHostServices`](super::SqlHostServices) getters returned
//! `Ok(None)` regardless of key. This stage turns that stub into a
//! real lookup:
//!
//! - [`SqlExtensionSpec`] is the record the configuration-provider
//!   returns per extension. Fields are `{name, path, config}` where
//!   `config` is a `HashMap<String, String>` — a flat string↔string
//!   map is the simplest shape that covers the ducklink
//!   `duckdb-extension-config.get-*` surface (bool / i64 / etc. get
//!   coerced from strings on read; type errors surface as
//!   [`ConfigError::TypeMismatch`](ducklink_runtime::extension::ConfigError::TypeMismatch)).
//! - [`parse_sql_extensions_from_body`] extracts the array from the
//!   `SystemConfiguration.body` when its `body_content_type` is
//!   `application/json`. Parse failures return the empty vec rather
//!   than exploding the whole boot — the ducklink audit's "one bad
//!   extension MUST NOT poison the whole system" rule applies to the
//!   spec-list too.
//!
//! ## JSON schema (informal, 9c-2b only)
//!
//! ```json
//! {
//!   "metadata": { "profile": "default", ... },
//!   "sql_extensions": [
//!     {
//!       "name": "reverse",
//!       "path": "/opt/wasmos/extensions/reverse.wasm",
//!       "config": { "greeting": "hello", "max_len": "1024" }
//!     }
//!   ]
//! }
//! ```
//!
//! `sql_extensions` is optional; missing / non-array yields the empty
//! vec. `name` and `path` are required per entry; missing either
//! drops that entry (again, per the "don't poison the boot" rule).
//! `config` is optional and defaults to empty.
//!
//! The eventual WIT-shaped surface (9c-3 concern) will replace this
//! with a typed `wasmos:configuration/sql-extensions` interface. The
//! Rust record shape here mirrors what that WIT will land as, so the
//! wire swap won't touch the [`SqlHostServices`] impl.

use std::collections::HashMap;
use std::path::PathBuf;

/// One SQL-extension entry as declared by the configuration-provider.
/// Rust mirror of the eventual `sql-extension-spec` WIT record — see
/// module docs for the JSON shape it parses out of the JSON-body
/// configuration.
#[derive(Debug, Clone)]
pub struct SqlExtensionSpec {
    /// Extension name — the log-record target suffix and the key
    /// under which registrations land into DuckDB (once Stage 9c-2c
    /// wires the real `create_scalar_function` binding). Doubles as
    /// the human-readable identity in boot events + audit records.
    pub name: String,
    /// Absolute path the extension's `.wasm` lives at. The discovery
    /// walk feeds this into [`ExtensionInstance::load`](super::ExtensionInstance::load);
    /// missing / non-regular files land as `Failed` discovery
    /// outcomes so operators see them in the boot record.
    pub path: PathBuf,
    /// Config map handed to the extension at load time. All values
    /// are strings; typed getters
    /// ([`get_bool`](ducklink_runtime::extension::ExtensionServices::get_bool)
    /// / [`get_i64`](ducklink_runtime::extension::ExtensionServices::get_i64)
    /// / etc.) coerce on read and surface parse failures as
    /// [`ConfigError::TypeMismatch`](ducklink_runtime::extension::ConfigError::TypeMismatch).
    ///
    /// The env-var operator-override slot cannot express configs
    /// (a PATH-style list has no key/value shape); env-var-discovered
    /// extensions land with an empty map. Populated configs flow only
    /// through the configuration-provider slot.
    pub config: HashMap<String, String>,
}

/// Parse the `sql_extensions` array out of a configuration-provider
/// JSON body. Returns the empty vec on any parse failure — one
/// broken configuration section MUST NOT prevent the rest of the boot
/// from proceeding (same rule ducklink applies to individual failed
/// extensions).
///
/// Non-JSON `content_type` short-circuits to empty without touching
/// the bytes — the WIT `body_content_type` slot is authoritative for
/// the encoding of `body`, and we don't guess.
///
/// Per-entry validation drops entries that fail to declare both a
/// non-empty `name` and a non-empty `path`. A dropped entry is
/// invisible to the boot record — it just doesn't discover as an
/// extension. Stage 9c-3's typed WIT surface will make these
/// mandatory at the schema level; until then, dropping is safer than
/// panicking.
pub fn parse_sql_extensions_from_body(
    body: &[u8],
    content_type: &str,
) -> Vec<SqlExtensionSpec> {
    if content_type != "application/json" {
        return Vec::new();
    }
    let value: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let arr = match value.get("sql_extensions").and_then(|v| v.as_array()) {
        Some(a) => a,
        None => return Vec::new(),
    };
    arr.iter().filter_map(spec_from_json).collect()
}

/// Convert one JSON object into a [`SqlExtensionSpec`]. Returns `None`
/// when required fields (`name`, `path`) are missing or non-strings;
/// `config` defaults to empty when absent.
fn spec_from_json(v: &serde_json::Value) -> Option<SqlExtensionSpec> {
    let obj = v.as_object()?;
    let name = obj.get("name").and_then(|n| n.as_str())?.trim().to_string();
    if name.is_empty() {
        return None;
    }
    let path_str = obj.get("path").and_then(|p| p.as_str())?.trim();
    if path_str.is_empty() {
        return None;
    }
    let mut config = HashMap::new();
    if let Some(cfg_obj) = obj.get("config").and_then(|c| c.as_object()) {
        for (k, val) in cfg_obj {
            // Coerce scalar JSON values to their `to_string` form so
            // the map stays string↔string. Objects / arrays are
            // dropped — the WIT surface for nested values lands in
            // 9c-3; string map covers the 9c-2b scope.
            let coerced: Option<String> = match val {
                serde_json::Value::String(s) => Some(s.clone()),
                serde_json::Value::Bool(b) => Some(b.to_string()),
                serde_json::Value::Number(n) => Some(n.to_string()),
                serde_json::Value::Null => None,
                _ => None,
            };
            if let Some(s) = coerced {
                config.insert(k.clone(), s);
            }
        }
    }
    Some(SqlExtensionSpec {
        name,
        path: PathBuf::from(path_str),
        config,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_valid_sql_extensions_array() {
        let body = br#"{
            "metadata": {"profile":"default"},
            "sql_extensions": [
                {
                    "name": "reverse",
                    "path": "/tmp/rev.wasm",
                    "config": {"greeting":"hello","max_len":"1024","strict":true}
                },
                {
                    "name": "upper",
                    "path": "/tmp/upper.wasm"
                }
            ]
        }"#;
        let specs = parse_sql_extensions_from_body(body, "application/json");
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].name, "reverse");
        assert_eq!(specs[0].path.to_str(), Some("/tmp/rev.wasm"));
        assert_eq!(specs[0].config.get("greeting"), Some(&"hello".to_string()));
        assert_eq!(specs[0].config.get("max_len"), Some(&"1024".to_string()));
        // Bool coerced to "true" string per the string-map contract.
        assert_eq!(specs[0].config.get("strict"), Some(&"true".to_string()));
        assert_eq!(specs[1].name, "upper");
        assert!(specs[1].config.is_empty());
    }

    #[test]
    fn non_json_content_type_returns_empty() {
        let body = b"anything at all";
        let specs = parse_sql_extensions_from_body(body, "application/x-recovery");
        assert!(specs.is_empty());
    }

    #[test]
    fn malformed_json_returns_empty_not_panic() {
        let body = b"{ not valid json";
        let specs = parse_sql_extensions_from_body(body, "application/json");
        assert!(specs.is_empty());
    }

    #[test]
    fn missing_sql_extensions_key_returns_empty() {
        let body = br#"{"metadata":{"profile":"default"}}"#;
        let specs = parse_sql_extensions_from_body(body, "application/json");
        assert!(specs.is_empty());
    }

    #[test]
    fn entries_missing_name_or_path_are_dropped() {
        let body = br#"{
            "sql_extensions": [
                {"path": "/tmp/x.wasm"},
                {"name": "", "path": "/tmp/y.wasm"},
                {"name": "ok", "path": "/tmp/ok.wasm"},
                {"name": "no-path"},
                {"name": "empty-path", "path": "   "}
            ]
        }"#;
        let specs = parse_sql_extensions_from_body(body, "application/json");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "ok");
    }

    #[test]
    fn non_scalar_config_values_are_dropped() {
        let body = br#"{
            "sql_extensions": [{
                "name": "n",
                "path": "/tmp/n.wasm",
                "config": {
                    "keep_string": "yes",
                    "keep_number": 42,
                    "drop_array": [1,2,3],
                    "drop_object": {"nested": true},
                    "drop_null": null
                }
            }]
        }"#;
        let specs = parse_sql_extensions_from_body(body, "application/json");
        assert_eq!(specs.len(), 1);
        let cfg = &specs[0].config;
        assert_eq!(cfg.get("keep_string"), Some(&"yes".to_string()));
        assert_eq!(cfg.get("keep_number"), Some(&"42".to_string()));
        assert!(!cfg.contains_key("drop_array"));
        assert!(!cfg.contains_key("drop_object"));
        assert!(!cfg.contains_key("drop_null"));
    }
}
