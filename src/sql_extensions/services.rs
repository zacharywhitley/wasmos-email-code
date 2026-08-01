//! `SqlHostServices` — the wasmos-side `ExtensionServices` sink.
//!
//! `ducklink-runtime`'s wasm-extension loader hands each guest a
//! `Box<dyn ExtensionServices>` — the trait a scalar/table/aggregate
//! extension calls back into for config lookup + logging + (in the
//! full trait) nested SQL execution. This module provides wasmos's
//! implementation.
//!
//! ## Stage 9c-2b scope (this stage)
//!
//! The sink now carries a real `HashMap<String, String>` config,
//! populated at construction time from the caller's
//! [`ExtensionConfig`](super::ExtensionConfig). The typed getters
//! (`get_bool` / `get_i64` / …) coerce the raw string on read; parse
//! failures surface as
//! [`ConfigError::TypeMismatch`](ducklink_runtime::extension::ConfigError::TypeMismatch)
//! naming the key, the target type, and the raw value. `get_string`
//! returns the raw string; `get_string_list` splits on commas
//! (trimmed) as a convention for env-friendly maps until Stage 9c-3
//! introduces typed list values. `list_keys(prefix)` filters + sorts
//! the config keys, returning a deterministic view.
//!
//! Every method still returns a **sensible default** on miss, not
//! `unimplemented!()`. Panicking mid-`load()` corrupts the wasm store
//! per the ducklink audit; safer to return `Ok(None)` and let the
//! guest fall back to a built-in default.
//!
//! ## Later stages
//!
//! - Stage 9c-2c wires the DuckDB-side `create_scalar_function`
//!   binding + per-instance `Mutex<Store>` concurrency guard; the
//!   sink shape here doesn't change.
//! - Stage 9c-2d (optional) grows `query`/`nested_exec` via a sibling
//!   `duckdb::Connection`; the trait defaults still stand until then.
//! - Stage 9c-3 swaps the flat `log` crate route for tracing-shaped
//!   structured events + drops the string↔string map for a typed
//!   `ConfigValue` variant.
//!
//! ## Concurrency
//!
//! `ExtensionServices: Send` (not `Sync`) — one boxed sink lives
//! inside each extension's `wasmtime::Store`. The store itself is
//! guarded by a per-extension `Mutex` on `ExtensionInstance` (Stage
//! 9c-2c concern) so concurrent DuckDB callbacks into the SAME
//! extension serialize; callbacks into DIFFERENT extensions run in
//! parallel.

use std::collections::HashMap;

use ducklink_runtime::extension::{ConfigError, ExtensionServices, LogField, LogLevel};

/// The wasmos implementation of `ExtensionServices`. Carries the
/// extension name (log-target attribution) + the config map fed to
/// the ducklink `duckdb-extension-config.get-*` surface.
pub struct SqlHostServices {
    /// Extension name — surfaces as a prefix on emitted log records
    /// so operators can filter `wasmos.sql.extension.<name>`.
    extension_name: String,
    /// Flat string↔string config map. Typed getters coerce on read
    /// (see [`parse_typed`] for the coercion helper).
    config: HashMap<String, String>,
}

impl SqlHostServices {
    /// Construct a sink for `extension_name` with an empty config
    /// map. Preserved for callers (and tests) that only need the
    /// logging + provider-version surfaces.
    pub fn new(extension_name: impl Into<String>) -> Self {
        Self {
            extension_name: extension_name.into(),
            config: HashMap::new(),
        }
    }

    /// Construct a sink for `extension_name` with a populated
    /// config map. The map is moved in — the caller (typically
    /// [`ExtensionInstance::services`](super::ExtensionInstance::services))
    /// clones it per-sink because ducklink owns the boxed sink for
    /// the extension's lifetime.
    pub fn with_config(
        extension_name: impl Into<String>,
        config: HashMap<String, String>,
    ) -> Self {
        Self {
            extension_name: extension_name.into(),
            config,
        }
    }

    /// Extension name backing this sink. Test-only accessor.
    pub fn extension_name(&self) -> &str {
        &self.extension_name
    }

    /// Number of configured keys. Convenience for tests +
    /// diagnostics.
    pub fn config_len(&self) -> usize {
        self.config.len()
    }
}

impl ExtensionServices for SqlHostServices {
    /// Provider version advertised to the guest. Guests may probe
    /// this early during `load()` to gate feature use.
    fn provider_version(&mut self) -> Result<String, ConfigError> {
        Ok(format!("wasmos-runtime/{}", env!("CARGO_PKG_VERSION")))
    }

    /// Keys currently configured on this sink, filtered by prefix
    /// and returned in sorted order for determinism. `None` prefix
    /// returns every key. Callers get an owned Vec — the sink retains
    /// ownership of the underlying map.
    fn list_keys(&mut self, prefix: Option<&str>) -> Result<Vec<String>, ConfigError> {
        let mut keys: Vec<String> = self
            .config
            .keys()
            .filter(|k| prefix.map_or(true, |p| k.starts_with(p)))
            .cloned()
            .collect();
        keys.sort();
        Ok(keys)
    }

    /// Raw string lookup. Guests treat `Ok(None)` as "use built-in
    /// default"; safer than panicking on an unset key because guests
    /// probe opportunistically during `load()`.
    fn get_string(&mut self, path: &str) -> Result<Option<String>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        Ok(self.config.get(path).cloned())
    }

    /// Bool lookup. Accepts `true` / `false` / `1` / `0` / `yes` /
    /// `no` / `on` / `off` (case-insensitive, whitespace-trimmed).
    /// Anything else returns [`ConfigError::TypeMismatch`].
    fn get_bool(&mut self, path: &str) -> Result<Option<bool>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        let raw = match self.config.get(path) {
            Some(s) => s,
            None => return Ok(None),
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(Some(true)),
            "false" | "0" | "no" | "off" => Ok(Some(false)),
            _ => Err(type_mismatch(path, "bool", raw)),
        }
    }

    /// Signed 64-bit integer lookup. Delegates to
    /// [`str::parse::<i64>`] after trimming; parse failure surfaces
    /// as [`ConfigError::TypeMismatch`].
    fn get_i64(&mut self, path: &str) -> Result<Option<i64>, ConfigError> {
        parse_typed::<i64>(&self.config, path, "i64")
    }

    /// Unsigned 64-bit integer lookup.
    fn get_u64(&mut self, path: &str) -> Result<Option<u64>, ConfigError> {
        parse_typed::<u64>(&self.config, path, "u64")
    }

    /// 64-bit floating-point lookup.
    fn get_f64(&mut self, path: &str) -> Result<Option<f64>, ConfigError> {
        parse_typed::<f64>(&self.config, path, "f64")
    }

    /// Byte-array lookup. Expects a lowercase hex encoding without a
    /// `0x` prefix (matching the ducklink audit's "hex is the
    /// interchange" convention). Odd-length / non-hex input surfaces
    /// as [`ConfigError::TypeMismatch`].
    fn get_bytes(&mut self, path: &str) -> Result<Option<Vec<u8>>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        let raw = match self.config.get(path) {
            Some(s) => s.trim(),
            None => return Ok(None),
        };
        if raw.len() % 2 != 0 {
            return Err(type_mismatch(path, "bytes (hex)", raw));
        }
        let mut out = Vec::with_capacity(raw.len() / 2);
        for chunk in raw.as_bytes().chunks(2) {
            let hex = std::str::from_utf8(chunk)
                .map_err(|_| type_mismatch(path, "bytes (hex)", raw))?;
            let byte = u8::from_str_radix(hex, 16)
                .map_err(|_| type_mismatch(path, "bytes (hex)", raw))?;
            out.push(byte);
        }
        Ok(Some(out))
    }

    /// Comma-separated string list. Each element is trimmed; empty
    /// elements are dropped so a trailing comma doesn't produce a
    /// bogus empty entry. Missing key returns `Ok(None)`; an empty
    /// stored value returns `Ok(Some(vec![]))` — the "explicitly
    /// empty" case is distinct from "not set".
    fn get_string_list(
        &mut self,
        path: &str,
    ) -> Result<Option<Vec<String>>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        let raw = match self.config.get(path) {
            Some(s) => s,
            None => return Ok(None),
        };
        let items: Vec<String> = raw
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        Ok(Some(items))
    }

    /// Route a guest log record through the standard `log` crate.
    /// Uses `target = "wasmos.sql.extension"` so subscribers can
    /// filter without pulling per-extension targets into their config;
    /// the extension name is prefixed into the message so it's still
    /// legible in flat log output.
    fn log(&mut self, level: LogLevel, message: &str, target: Option<&str>) {
        let level = to_log_level(level);
        let ext = &self.extension_name;
        match target {
            Some(t) => log::log!(
                target: "wasmos.sql.extension",
                level,
                "[{ext}][{t}] {message}",
            ),
            None => log::log!(
                target: "wasmos.sql.extension",
                level,
                "[{ext}] {message}",
            ),
        }
    }

    /// Structured-fields log emission. Fields are folded into a
    /// `key=value` tail — the standard `log` crate does not carry
    /// structured fields natively (that's `tracing`'s job); adopting
    /// the richer surface is queued for the 9c-3 observability pass.
    fn log_fields(&mut self, level: LogLevel, message: &str, fields: &[LogField]) {
        let level = to_log_level(level);
        let ext = &self.extension_name;
        if fields.is_empty() {
            log::log!(
                target: "wasmos.sql.extension",
                level,
                "[{ext}] {message}",
            );
        } else {
            // Build the "key=value key=value" tail. Owned strings only
            // — the ducklink audit calls out that arg conversion should
            // happen before any lock is held; the pattern applies here
            // as a baseline even though this sink has no lock.
            let tail: Vec<String> =
                fields.iter().map(|f| format!("{}={}", f.key, f.value)).collect();
            log::log!(
                target: "wasmos.sql.extension",
                level,
                "[{ext}] {message} {}",
                tail.join(" "),
            );
        }
    }

    // `query` and `nested_exec` intentionally left at trait defaults —
    // both return `Err("... not available in this host")`. A scalar
    // extension (Stage 9c-2c's `reverse`) does not re-enter DuckDB, so
    // the defaults are sufficient. Stage 9c-2d (optional) grows real
    // impls backed by a sibling `duckdb::Connection` when a demo
    // requires nested SQL — see the plan for the sibling-connection +
    // `NestedExecDepthGuard` shape.
}

/// Bridge ducklink's [`LogLevel`] to the `log` crate's `Level`. Both
/// enums are five-variant and the mapping is 1:1.
fn to_log_level(level: LogLevel) -> log::Level {
    match level {
        LogLevel::Trace => log::Level::Trace,
        LogLevel::Debug => log::Level::Debug,
        LogLevel::Info => log::Level::Info,
        LogLevel::Warn => log::Level::Warn,
        LogLevel::Error => log::Level::Error,
    }
}

/// Build a `TypeMismatch` error whose message names the key, the
/// target type, and the raw value. Uniform shape across every typed
/// getter so a downstream operator sees the same diagnostic template.
fn type_mismatch(key: &str, target: &str, raw: &str) -> ConfigError {
    ConfigError::TypeMismatch(format!(
        "config key '{key}': cannot parse '{raw}' as {target}",
    ))
}

/// Generic "look up + trim + parse" helper for the numeric getters.
/// Factored out because `get_i64` / `get_u64` / `get_f64` share the
/// exact same shape modulo the target type.
fn parse_typed<T: std::str::FromStr>(
    config: &HashMap<String, String>,
    path: &str,
    target: &'static str,
) -> Result<Option<T>, ConfigError> {
    if path.is_empty() {
        return Err(ConfigError::InvalidKey(
            "empty config key is not addressable".into(),
        ));
    }
    let raw = match config.get(path) {
        Some(s) => s,
        None => return Ok(None),
    };
    raw.trim()
        .parse::<T>()
        .map(Some)
        .map_err(|_| type_mismatch(path, target, raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn services_with(pairs: &[(&str, &str)]) -> SqlHostServices {
        let mut map = HashMap::new();
        for (k, v) in pairs {
            map.insert((*k).to_string(), (*v).to_string());
        }
        SqlHostServices::with_config("test-ext", map)
    }

    #[test]
    fn provider_version_reports_crate_version() {
        let mut svc = SqlHostServices::new("test-ext");
        let v = svc.provider_version().expect("provider_version");
        assert!(v.starts_with("wasmos-runtime/"));
        assert!(v.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn empty_config_returns_none_for_every_getter() {
        let mut svc = SqlHostServices::new("test-ext");
        assert_eq!(svc.get_string("k").unwrap(), None);
        assert_eq!(svc.get_bool("k").unwrap(), None);
        assert_eq!(svc.get_i64("k").unwrap(), None);
        assert_eq!(svc.get_u64("k").unwrap(), None);
        assert_eq!(svc.get_f64("k").unwrap(), None);
        assert_eq!(svc.get_bytes("k").unwrap(), None);
        assert_eq!(svc.get_string_list("k").unwrap(), None);
        assert!(svc.list_keys(None).unwrap().is_empty());
    }

    #[test]
    fn get_string_returns_the_configured_value() {
        let mut svc = services_with(&[("greeting", "hello")]);
        assert_eq!(
            svc.get_string("greeting").unwrap(),
            Some("hello".to_string()),
        );
        assert_eq!(svc.get_string("missing").unwrap(), None);
    }

    #[test]
    fn get_bool_accepts_common_forms_and_is_case_insensitive() {
        let mut svc = services_with(&[
            ("t1", "true"),
            ("t2", "TRUE"),
            ("t3", "1"),
            ("t4", "yes"),
            ("t5", " on "),
            ("f1", "false"),
            ("f2", "False"),
            ("f3", "0"),
            ("f4", "no"),
            ("f5", "off"),
        ]);
        for k in ["t1", "t2", "t3", "t4", "t5"] {
            assert_eq!(svc.get_bool(k).unwrap(), Some(true), "key {k}");
        }
        for k in ["f1", "f2", "f3", "f4", "f5"] {
            assert_eq!(svc.get_bool(k).unwrap(), Some(false), "key {k}");
        }
    }

    #[test]
    fn get_bool_rejects_garbage_with_type_mismatch() {
        let mut svc = services_with(&[("bad", "maybe")]);
        let err = svc.get_bool("bad").unwrap_err();
        match err {
            ConfigError::TypeMismatch(msg) => {
                assert!(msg.contains("bad"), "msg was: {msg}");
                assert!(msg.contains("bool"), "msg was: {msg}");
                assert!(msg.contains("maybe"), "msg was: {msg}");
            }
            other => panic!("expected TypeMismatch, got {other:?}"),
        }
    }

    #[test]
    fn get_i64_parses_signed_integers() {
        let mut svc = services_with(&[
            ("pos", "42"),
            ("neg", "-7"),
            ("padded", "  1024  "),
        ]);
        assert_eq!(svc.get_i64("pos").unwrap(), Some(42));
        assert_eq!(svc.get_i64("neg").unwrap(), Some(-7));
        assert_eq!(svc.get_i64("padded").unwrap(), Some(1024));
    }

    #[test]
    fn get_i64_rejects_non_numeric_with_type_mismatch() {
        let mut svc = services_with(&[("bad", "twelve")]);
        assert!(matches!(
            svc.get_i64("bad"),
            Err(ConfigError::TypeMismatch(_))
        ));
    }

    #[test]
    fn get_u64_rejects_negative_via_typemismatch() {
        // u64::from_str fails on '-1', which we surface as TypeMismatch
        // — matches the ducklink shape ("could not coerce this string
        // to that type").
        let mut svc = services_with(&[("neg", "-1")]);
        assert!(matches!(
            svc.get_u64("neg"),
            Err(ConfigError::TypeMismatch(_))
        ));
    }

    #[test]
    fn get_f64_parses_decimals() {
        let mut svc = services_with(&[("pi", "3.14"), ("neg", "-0.5")]);
        assert_eq!(svc.get_f64("pi").unwrap(), Some(3.14));
        assert_eq!(svc.get_f64("neg").unwrap(), Some(-0.5));
    }

    #[test]
    fn get_bytes_parses_lowercase_hex() {
        let mut svc = services_with(&[("k", "deadbeef")]);
        assert_eq!(svc.get_bytes("k").unwrap(), Some(vec![0xde, 0xad, 0xbe, 0xef]));
    }

    #[test]
    fn get_bytes_rejects_odd_length_or_non_hex() {
        let mut svc = services_with(&[("odd", "abc"), ("bad", "zzzz")]);
        assert!(matches!(
            svc.get_bytes("odd"),
            Err(ConfigError::TypeMismatch(_))
        ));
        assert!(matches!(
            svc.get_bytes("bad"),
            Err(ConfigError::TypeMismatch(_))
        ));
    }

    #[test]
    fn get_string_list_splits_on_comma_and_trims() {
        let mut svc = services_with(&[("items", " a, b ,c,  ,d,")]);
        assert_eq!(
            svc.get_string_list("items").unwrap(),
            Some(vec!["a".into(), "b".into(), "c".into(), "d".into()]),
        );
    }

    #[test]
    fn get_string_list_distinguishes_missing_from_empty() {
        let mut svc = services_with(&[("empty", "")]);
        assert_eq!(svc.get_string_list("empty").unwrap(), Some(Vec::new()));
        assert_eq!(svc.get_string_list("missing").unwrap(), None);
    }

    #[test]
    fn list_keys_returns_sorted_and_prefix_filtered() {
        let mut svc = services_with(&[
            ("sql.timeout_ms", "1000"),
            ("sql.strict", "true"),
            ("log.level", "debug"),
        ]);
        assert_eq!(
            svc.list_keys(None).unwrap(),
            vec!["log.level", "sql.strict", "sql.timeout_ms"],
        );
        assert_eq!(
            svc.list_keys(Some("sql.")).unwrap(),
            vec!["sql.strict", "sql.timeout_ms"],
        );
        assert!(svc.list_keys(Some("nope.")).unwrap().is_empty());
    }

    #[test]
    fn empty_key_returns_invalidkey() {
        let mut svc = SqlHostServices::new("test-ext");
        assert!(matches!(
            svc.get_string(""),
            Err(ConfigError::InvalidKey(_))
        ));
        assert!(matches!(svc.get_bool(""), Err(ConfigError::InvalidKey(_))));
        assert!(matches!(svc.get_i64(""), Err(ConfigError::InvalidKey(_))));
        assert!(matches!(svc.get_u64(""), Err(ConfigError::InvalidKey(_))));
        assert!(matches!(svc.get_f64(""), Err(ConfigError::InvalidKey(_))));
        assert!(matches!(
            svc.get_bytes(""),
            Err(ConfigError::InvalidKey(_))
        ));
        assert!(matches!(
            svc.get_string_list(""),
            Err(ConfigError::InvalidKey(_))
        ));
    }

    #[test]
    fn log_does_not_panic_with_or_without_target() {
        let mut svc = SqlHostServices::new("test-ext");
        // No subscriber attached in the test harness; the calls just
        // must not panic. Filtering happens in the `log` facade.
        svc.log(LogLevel::Info, "hello", None);
        svc.log(LogLevel::Warn, "hello", Some("subsystem"));
    }

    #[test]
    fn log_fields_folds_key_value_pairs() {
        let mut svc = SqlHostServices::new("test-ext");
        let fields = vec![
            LogField { key: "op".into(), value: "load".into() },
            LogField { key: "n".into(), value: "1".into() },
        ];
        svc.log_fields(LogLevel::Debug, "call", &fields);
        svc.log_fields(LogLevel::Debug, "empty", &[]);
    }

    #[test]
    fn nested_exec_and_query_return_unavailable_by_default() {
        let mut svc = SqlHostServices::new("test-ext");
        assert!(svc.query("SELECT 1").is_err());
        assert!(svc.nested_exec("SELECT 1").is_err());
    }
}
