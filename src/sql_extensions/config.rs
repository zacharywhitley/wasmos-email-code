//! Configuration-provider integration for WASM-authored SQL extensions.
//!
//! Stage 9c-2b — the "config lookup that actually flows" step.
//!
//! Stage 9c-2a's [`ExtensionConfig`] was a placeholder; the discovery
//! walk fed every extension `ExtensionConfig::default()` and the
//! [`SqlHostServices`](super::SqlHostServices) getters returned
//! `Ok(None)` regardless of key. Stage 9c-2b turned that stub into a
//! real lookup backed by a flat `HashMap<String, String>`. Stage 9c-3
//! (this stage, Part B) grows that map into
//! `HashMap<String, `[`ConfigValue`]`>` — the JSON parser types cells
//! at load time so [`SqlHostServices`](super::SqlHostServices)' typed
//! getters can pattern-match the variant instead of re-parsing on
//! every read.
//!
//! - [`ConfigValue`] — the typed enum. Bool / signed / unsigned /
//!   float / string / hex bytes / string list.
//! - [`SqlExtensionSpec`] is the record the configuration-provider
//!   returns per extension. Fields are `{name, path, config}` where
//!   `config` is a `HashMap<String, `[`ConfigValue`]`>`. JSON scalar
//!   types map 1:1 (bool → `Bool`, number → `I64` / `U64` / `F64`,
//!   string → `String`); JSON arrays of strings become `List`;
//!   anything else is dropped.
//! - [`parse_sql_extensions_from_body`] extracts the array from the
//!   `SystemConfiguration.body` when its `body_content_type` is
//!   `application/json`. Parse failures return the empty vec rather
//!   than exploding the whole boot — the ducklink audit's "one bad
//!   extension MUST NOT poison the whole system" rule applies to the
//!   spec-list too.
//!
//! ## Backwards compat — env-var + legacy string entries
//!
//! Not every discovery slot can express a type: the
//! `WASMOS_SQL_EXTENSIONS_PATH` env-var slot ships bare paths with no
//! key/value companion, and downstream integrations may hand the
//! system a `HashMap<String, String>` verbatim (e.g. a legacy
//! configuration path that predates the typed WIT). A
//! [`ConfigValue::String`] cell is therefore treated as a
//! parse-on-fallback source by every typed getter in
//! [`SqlHostServices`](super::SqlHostServices) — "typed when possible,
//! parse on fallback". Typed cells never fall back through string
//! parsing; they surface a mismatch directly.
//!
//! ## JSON schema (informal)
//!
//! ```json
//! {
//!   "metadata": { "profile": "default", ... },
//!   "sql_extensions": [
//!     {
//!       "name": "reverse",
//!       "path": "/opt/wasmos/extensions/reverse.wasm",
//!       "config": {
//!         "greeting": "hello",
//!         "max_len": 1024,
//!         "strict": true,
//!         "hosts": ["a", "b", "c"]
//!       }
//!     }
//!   ]
//! }
//! ```
//!
//! `sql_extensions` is optional; missing / non-array yields the empty
//! vec. `name` and `path` are required per entry; missing either
//! drops that entry (again, per the "don't poison the boot" rule).
//! `config` is optional and defaults to empty.

use std::collections::HashMap;
use std::path::PathBuf;

/// A typed configuration value handed to a WASM-authored SQL
/// extension. Parsed once at load time out of the JSON body (JSON
/// already carries type information — bool vs number vs string vs
/// array) and stored as the enum variant matching the JSON type; the
/// typed getters on
/// [`SqlHostServices`](super::SqlHostServices) then pattern-match
/// against the variant rather than re-parsing the raw string on
/// every read.
///
/// A [`ConfigValue::String`] cell is treated as a **parse-on-fallback**
/// source by every typed getter — so env-var-shaped configs (which
/// cannot express a type) and legacy string→string integrations keep
/// working transparently. Typed cells never fall back through string
/// parsing; a wrong-type read on a typed cell surfaces
/// [`ConfigError::TypeMismatch`](ducklink_runtime::extension::ConfigError::TypeMismatch)
/// with the same message shape Stage 9c-2b established.
///
/// Byte payloads are intentionally not surfaced by the JSON parser
/// (JSON has no bytes literal — the caller declares a hex string and
/// `get_bytes` parses on read); the `Bytes` variant exists for
/// programmatic constructors (Rust downstream, future WIT surface).
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigValue {
    /// A raw string value. Both the "declared as a JSON string"
    /// producer and the "no type expressible in this slot" producer
    /// (env-var, legacy map) land here — the getters differentiate
    /// via the parse-on-fallback rule documented above.
    String(String),
    /// A boolean value. JSON `true` / `false` produce this variant
    /// directly; the string forms (`"true"`, `"1"`, `"yes"`, …) stay
    /// [`ConfigValue::String`] and coerce on read.
    Bool(bool),
    /// A signed 64-bit integer. Produced by JSON numbers that fit
    /// in `i64` and are not positive-and-too-large (positive values
    /// bigger than `i64::MAX` produce [`ConfigValue::U64`]; anything
    /// with a decimal fraction produces [`ConfigValue::F64`]).
    I64(i64),
    /// An unsigned 64-bit integer. Produced by JSON numbers that
    /// exceed `i64::MAX` but fit in `u64`.
    U64(u64),
    /// A 64-bit floating-point value. Produced by JSON numbers with
    /// a fractional part or an exponent that don't fit exactly in an
    /// integer.
    F64(f64),
    /// A byte payload. NOT produced by the JSON parser — reserved
    /// for programmatic construction paths (Rust downstream + the
    /// eventual WIT surface). `get_bytes` on a
    /// [`ConfigValue::String`] runs the Stage 9c-2b hex-decode
    /// fallback.
    Bytes(Vec<u8>),
    /// A list of strings. Produced by a JSON array whose elements
    /// are all strings; mixed / non-string arrays are dropped. The
    /// [`ConfigValue::String`] fallback for `get_string_list` still
    /// runs the comma-split convention Stage 9c-2b established.
    List(Vec<String>),
}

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
    /// Config map handed to the extension at load time. Cells are
    /// typed at load time from the JSON body (see [`ConfigValue`]);
    /// [`SqlHostServices`](super::SqlHostServices)' typed getters
    /// pattern-match on the variant instead of re-parsing on read.
    ///
    /// The env-var operator-override slot cannot express configs
    /// (a PATH-style list has no key/value shape); env-var-discovered
    /// extensions land with an empty map. Populated configs flow only
    /// through the configuration-provider slot.
    pub config: HashMap<String, ConfigValue>,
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
/// extension.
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
            if let Some(cv) = config_value_from_json(val) {
                config.insert(k.clone(), cv);
            }
        }
    }
    Some(SqlExtensionSpec {
        name,
        path: PathBuf::from(path_str),
        config,
    })
}

/// Type each JSON scalar / string-array cell into a [`ConfigValue`]
/// variant. Numbers pick the narrowest of `I64` / `U64` / `F64` that
/// fits; strings land as `String`; booleans as `Bool`; string arrays
/// as `List`. Anything else (nulls, nested objects, arrays with
/// non-string elements) is dropped — the drop keeps this slice
/// backward-compatible with the Stage 9c-2b "unknown values drop"
/// rule so an operator-supplied nested payload doesn't break the
/// spec parse.
fn config_value_from_json(val: &serde_json::Value) -> Option<ConfigValue> {
    match val {
        serde_json::Value::String(s) => Some(ConfigValue::String(s.clone())),
        serde_json::Value::Bool(b) => Some(ConfigValue::Bool(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(ConfigValue::I64(i))
            } else if let Some(u) = n.as_u64() {
                Some(ConfigValue::U64(u))
            } else {
                n.as_f64().map(ConfigValue::F64)
            }
        }
        serde_json::Value::Array(items) => {
            // Only homogeneous string arrays land as List; anything
            // else drops rather than approximate.
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item.as_str() {
                    Some(s) => out.push(s.to_string()),
                    None => return None,
                }
            }
            Some(ConfigValue::List(out))
        }
        serde_json::Value::Null | serde_json::Value::Object(_) => None,
    }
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
                    "config": {
                        "greeting":"hello",
                        "max_len":1024,
                        "strict":true,
                        "hosts":["a","b","c"]
                    }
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
        assert_eq!(
            specs[0].config.get("greeting"),
            Some(&ConfigValue::String("hello".into())),
        );
        assert_eq!(
            specs[0].config.get("max_len"),
            Some(&ConfigValue::I64(1024)),
        );
        assert_eq!(
            specs[0].config.get("strict"),
            Some(&ConfigValue::Bool(true)),
        );
        assert_eq!(
            specs[0].config.get("hosts"),
            Some(&ConfigValue::List(vec!["a".into(), "b".into(), "c".into()])),
        );
        assert_eq!(specs[1].name, "upper");
        assert!(specs[1].config.is_empty());
    }

    #[test]
    fn number_variants_pick_narrowest_fit() {
        // A plain integer that fits in i64 lands as I64; a value
        // exceeding i64::MAX but fitting in u64 lands as U64; a
        // number with a fractional part lands as F64.
        let body = br#"{
            "sql_extensions": [{
                "name": "n",
                "path": "/tmp/n.wasm",
                "config": {
                    "small_i": 42,
                    "big_u": 18000000000000000000,
                    "pi": 3.14,
                    "neg": -7
                }
            }]
        }"#;
        let specs = parse_sql_extensions_from_body(body, "application/json");
        assert_eq!(specs.len(), 1);
        let cfg = &specs[0].config;
        assert_eq!(cfg.get("small_i"), Some(&ConfigValue::I64(42)));
        assert_eq!(cfg.get("neg"), Some(&ConfigValue::I64(-7)));
        assert_eq!(
            cfg.get("big_u"),
            Some(&ConfigValue::U64(18_000_000_000_000_000_000)),
        );
        // f64 equality is exact for the JSON deserializer here.
        assert_eq!(cfg.get("pi"), Some(&ConfigValue::F64(3.14)));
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
        // Null + nested objects still drop (no matching variant);
        // mixed-type arrays drop (List is string-only). A homogeneous
        // string array lands as ConfigValue::List.
        let body = br#"{
            "sql_extensions": [{
                "name": "n",
                "path": "/tmp/n.wasm",
                "config": {
                    "keep_string": "yes",
                    "keep_number": 42,
                    "keep_list": ["a","b"],
                    "drop_mixed_array": [1,"two",3],
                    "drop_object": {"nested": true},
                    "drop_null": null
                }
            }]
        }"#;
        let specs = parse_sql_extensions_from_body(body, "application/json");
        assert_eq!(specs.len(), 1);
        let cfg = &specs[0].config;
        assert_eq!(
            cfg.get("keep_string"),
            Some(&ConfigValue::String("yes".into())),
        );
        assert_eq!(cfg.get("keep_number"), Some(&ConfigValue::I64(42)));
        assert_eq!(
            cfg.get("keep_list"),
            Some(&ConfigValue::List(vec!["a".into(), "b".into()])),
        );
        assert!(!cfg.contains_key("drop_mixed_array"));
        assert!(!cfg.contains_key("drop_object"));
        assert!(!cfg.contains_key("drop_null"));
    }
}
