//! `SqlHostServices` — the wasmos-side `ExtensionServices` sink.
//!
//! `ducklink-runtime`'s wasm-extension loader hands each guest a
//! `Box<dyn ExtensionServices>` — the trait a scalar/table/aggregate
//! extension calls back into for config lookup + logging + (in the
//! full trait) nested SQL execution. This module provides wasmos's
//! implementation.
//!
//! ## Stage 9c-2b scope (superseded — retained for context)
//!
//! Stage 9c-2b landed the sink's real config map and the typed-getter
//! surface (`get_bool` / `get_i64` / …), which coerced values on read
//! from a flat `HashMap<String, String>`. Stage 9c-3 (see below)
//! keeps every observable behaviour but shifts type inference to
//! load time via [`ConfigValue`](super::config::ConfigValue).
//! `list_keys(prefix)` filters + sorts the config keys, returning a
//! deterministic view.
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
//!
//! ## Stage 9c-3 (this stage)
//!
//! Two independent moves:
//!
//! - Part A: `log` / `log_fields` now route through
//!   `tracing::event!` at the requested level with `target =
//!   "wasmos.sql.extension"`. The extension name lands as a
//!   structured `extension.name` field (not just a message prefix)
//!   so subscribers that render fields (JSON, OTLP) can filter/group
//!   by extension without regex on the message. Structured `fields`
//!   from `log_fields` land as a debug-formatted `fields` field on
//!   the event — ducklink's `LogField` is a string/string pair, so
//!   per-variant `?`/`=`/`%` selectors don't apply; a per-field loop
//!   moves in the moment ducklink grows typed values.
//! - Part B: the flat `HashMap<String, String>` gives way to
//!   `HashMap<String, ConfigValue>` — the JSON parser types values
//!   at load time (bool → `Bool`, number → `I64` / `U64` / `F64`,
//!   string → `String`, array → `List`) and the typed getters just
//!   pattern-match the variant. A `ConfigValue::String` still parses
//!   on-read as a fallback so env-var-shaped configs (which cannot
//!   express types) keep working. `ConfigError::TypeMismatch` still
//!   surfaces on wrong-type reads with the same message shape.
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

use super::config::ConfigValue;

/// The wasmos implementation of `ExtensionServices`. Carries the
/// extension name (log-target attribution) + the config map fed to
/// the ducklink `duckdb-extension-config.get-*` surface.
pub struct SqlHostServices {
    /// Extension name — surfaces on emitted log records as the
    /// structured `extension.name` field so operators can filter
    /// `wasmos.sql.extension` by extension identity without regexing
    /// the message.
    extension_name: String,
    /// Typed config map. JSON-typed cells are pattern-matched
    /// directly by the typed getters; [`ConfigValue::String`] cells
    /// fall through to parse-on-read so env-var + legacy string-only
    /// configs keep working (see the module docs on
    /// [`super::config`]).
    config: HashMap<String, ConfigValue>,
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
    /// typed-value config map. The map is moved in — the caller
    /// (typically
    /// [`ExtensionInstance::services`](super::ExtensionInstance::services))
    /// clones it per-sink because ducklink owns the boxed sink for
    /// the extension's lifetime.
    pub fn with_config(
        extension_name: impl Into<String>,
        config: HashMap<String, ConfigValue>,
    ) -> Self {
        Self {
            extension_name: extension_name.into(),
            config,
        }
    }

    /// Construct a sink from a legacy `HashMap<String, String>` —
    /// every entry lands as a [`ConfigValue::String`] cell, which the
    /// typed getters coerce on read via the Stage 9c-2b parse
    /// fallback. Convenience for env-var-shaped configs + downstream
    /// callers that predate the typed variant.
    pub fn with_string_config(
        extension_name: impl Into<String>,
        config: HashMap<String, String>,
    ) -> Self {
        let typed = config
            .into_iter()
            .map(|(k, v)| (k, ConfigValue::String(v)))
            .collect();
        Self::with_config(extension_name, typed)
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

    /// String lookup. Pattern-matches [`ConfigValue::String`] and
    /// returns the value; typed cells surface
    /// [`ConfigError::TypeMismatch`] rather than being coerced (a
    /// bool or number was declared with an explicit type by the
    /// caller — silently stringifying would erase that contract).
    /// Missing key returns `Ok(None)` — guests treat that as "use
    /// built-in default"; safer than panicking on an unset key
    /// because guests probe opportunistically during `load()`.
    fn get_string(&mut self, path: &str) -> Result<Option<String>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        match self.config.get(path) {
            None => Ok(None),
            Some(ConfigValue::String(s)) => Ok(Some(s.clone())),
            Some(other) => Err(variant_mismatch(path, "string", other)),
        }
    }

    /// Bool lookup. Direct match on [`ConfigValue::Bool`]; a
    /// [`ConfigValue::String`] cell parses on read via the Stage
    /// 9c-2b fallback (`true` / `false` / `1` / `0` / `yes` / `no`
    /// / `on` / `off`, case-insensitive, whitespace-trimmed). Any
    /// other typed variant surfaces [`ConfigError::TypeMismatch`].
    fn get_bool(&mut self, path: &str) -> Result<Option<bool>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        match self.config.get(path) {
            None => Ok(None),
            Some(ConfigValue::Bool(b)) => Ok(Some(*b)),
            Some(ConfigValue::String(raw)) => parse_bool_fallback(path, raw),
            Some(other) => Err(variant_mismatch(path, "bool", other)),
        }
    }

    /// Signed 64-bit integer lookup. Direct match on
    /// [`ConfigValue::I64`]; a [`ConfigValue::U64`] value fitting in
    /// `i64` converts losslessly. String cells parse-on-fallback via
    /// [`str::parse::<i64>`]; anything else surfaces
    /// [`ConfigError::TypeMismatch`].
    fn get_i64(&mut self, path: &str) -> Result<Option<i64>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        match self.config.get(path) {
            None => Ok(None),
            Some(ConfigValue::I64(i)) => Ok(Some(*i)),
            Some(ConfigValue::U64(u)) => i64::try_from(*u)
                .map(Some)
                .map_err(|_| type_mismatch(path, "i64", &u.to_string())),
            Some(ConfigValue::String(raw)) => parse_string_fallback::<i64>(path, raw, "i64"),
            Some(other) => Err(variant_mismatch(path, "i64", other)),
        }
    }

    /// Unsigned 64-bit integer lookup. Direct match on
    /// [`ConfigValue::U64`]; a [`ConfigValue::I64`] value >= 0
    /// converts losslessly. String cells parse-on-fallback.
    fn get_u64(&mut self, path: &str) -> Result<Option<u64>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        match self.config.get(path) {
            None => Ok(None),
            Some(ConfigValue::U64(u)) => Ok(Some(*u)),
            Some(ConfigValue::I64(i)) => u64::try_from(*i)
                .map(Some)
                .map_err(|_| type_mismatch(path, "u64", &i.to_string())),
            Some(ConfigValue::String(raw)) => parse_string_fallback::<u64>(path, raw, "u64"),
            Some(other) => Err(variant_mismatch(path, "u64", other)),
        }
    }

    /// 64-bit floating-point lookup. Direct match on
    /// [`ConfigValue::F64`]; [`ConfigValue::I64`] / [`ConfigValue::U64`]
    /// convert lossily via `as` (i64 → f64 loses precision past 2^53
    /// but is still the expected coercion for a float getter).
    /// String cells parse-on-fallback.
    fn get_f64(&mut self, path: &str) -> Result<Option<f64>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        match self.config.get(path) {
            None => Ok(None),
            Some(ConfigValue::F64(f)) => Ok(Some(*f)),
            #[allow(clippy::cast_precision_loss)]
            Some(ConfigValue::I64(i)) => Ok(Some(*i as f64)),
            #[allow(clippy::cast_precision_loss)]
            Some(ConfigValue::U64(u)) => Ok(Some(*u as f64)),
            Some(ConfigValue::String(raw)) => parse_string_fallback::<f64>(path, raw, "f64"),
            Some(other) => Err(variant_mismatch(path, "f64", other)),
        }
    }

    /// Byte-array lookup. Direct match on [`ConfigValue::Bytes`];
    /// [`ConfigValue::String`] cells parse as lowercase hex without a
    /// `0x` prefix (matching the ducklink audit's "hex is the
    /// interchange" convention). Odd-length / non-hex input surfaces
    /// [`ConfigError::TypeMismatch`]; other variants same.
    fn get_bytes(&mut self, path: &str) -> Result<Option<Vec<u8>>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        match self.config.get(path) {
            None => Ok(None),
            Some(ConfigValue::Bytes(v)) => Ok(Some(v.clone())),
            Some(ConfigValue::String(raw)) => parse_bytes_fallback(path, raw),
            Some(other) => Err(variant_mismatch(path, "bytes", other)),
        }
    }

    /// String-list lookup. Direct match on [`ConfigValue::List`];
    /// [`ConfigValue::String`] cells split on commas (each element
    /// trimmed; empty elements dropped so a trailing comma doesn't
    /// produce a bogus empty entry). Missing key returns `Ok(None)`;
    /// an empty stored String value returns `Ok(Some(vec![]))` — the
    /// "explicitly empty" case is distinct from "not set".
    fn get_string_list(
        &mut self,
        path: &str,
    ) -> Result<Option<Vec<String>>, ConfigError> {
        if path.is_empty() {
            return Err(ConfigError::InvalidKey(
                "empty config key is not addressable".into(),
            ));
        }
        match self.config.get(path) {
            None => Ok(None),
            Some(ConfigValue::List(v)) => Ok(Some(v.clone())),
            Some(ConfigValue::String(raw)) => Ok(Some(
                raw.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
            )),
            Some(other) => Err(variant_mismatch(path, "list<string>", other)),
        }
    }

    /// Route a guest log record through `tracing`. Uses
    /// `target = "wasmos.sql.extension"` so subscribers filter without
    /// pulling per-extension targets into their config; the extension
    /// name lands as a structured `extension.name` field so subscribers
    /// that render fields (JSON, OTLP, …) can filter/group by
    /// extension without regexing the message. An optional
    /// caller-supplied sub-`target` (e.g. `"loader"` / `"query"`) lands
    /// as a structured `subtarget` field for the same reason.
    fn log(&mut self, level: LogLevel, message: &str, target: Option<&str>) {
        // Match on the ducklink LogLevel + emit at the corresponding
        // static tracing Level. `event!` requires the level literal at
        // compile time; a `to_tracing_level` helper doesn't fit — every
        // arm has to expand a distinct macro invocation.
        emit_event(
            &self.extension_name,
            level,
            message,
            target,
            &[],
        );
    }

    /// Structured-fields log emission. Each [`LogField`] lands as a
    /// tracing field named `fields` carrying the debug-formatted
    /// slice — ducklink's LogField is `{key: String, value: String}`
    /// (a single value shape, no variants), so the value formatting
    /// selector reduces to display for strings. Emitting the slice
    /// under one field keeps the payload structured (subscribers see
    /// it as a nested value in JSON output) while accepting arbitrary
    /// runtime-supplied keys — tracing's `event!` requires static
    /// field names, so per-key promotion isn't representable.
    ///
    /// When ducklink grows a typed LogField value (bool / i64 / …),
    /// the iteration below can select `?` / `=` / `%` per-variant
    /// against the same event site.
    fn log_fields(&mut self, level: LogLevel, message: &str, fields: &[LogField]) {
        emit_event(
            &self.extension_name,
            level,
            message,
            None,
            fields,
        );
    }

    // `query` and `nested_exec` intentionally left at trait defaults —
    // both return `Err("... not available in this host")`. A scalar
    // extension (Stage 9c-2c's `reverse`) does not re-enter DuckDB, so
    // the defaults are sufficient. Stage 9c-2d (optional) grows real
    // impls backed by a sibling `duckdb::Connection` when a demo
    // requires nested SQL — see the plan for the sibling-connection +
    // `NestedExecDepthGuard` shape.
}

/// Emit one `tracing::event!` at the caller-supplied [`LogLevel`],
/// tagged with `target = "wasmos.sql.extension"` and structured
/// fields `extension.name` (always), `subtarget` (when the guest
/// supplied one), and `fields` (Debug-formatted slice, when the
/// guest supplied structured fields).
///
/// `event!` requires the level literal at compile time — the outer
/// match expands to one arm per level, and each arm passes the same
/// field-list. Empty `fields` and `subtarget=None` cases still
/// materialize the field structurally so subscribers see a consistent
/// shape across every emitted event.
fn emit_event(
    ext: &str,
    level: LogLevel,
    message: &str,
    subtarget: Option<&str>,
    fields: &[LogField],
) {
    // Debug-formatted slice under a single `fields` name — ducklink's
    // LogField carries strings on both sides so no per-variant
    // selector applies. When ducklink grows typed variants this is
    // where a per-field loop lands.
    //
    // `subtarget` renders as the empty string when the guest didn't
    // supply one; a sibling `has_subtarget` bool distinguishes the
    // "explicitly empty" vs "not set" case for subscribers that key
    // off structured fields.
    let sub_display = subtarget.unwrap_or("");
    let has_sub = subtarget.is_some();
    let has_fields = !fields.is_empty();
    match level {
        LogLevel::Trace => tracing::event!(
            target: "wasmos.sql.extension",
            tracing::Level::TRACE,
            extension.name = %ext,
            subtarget = %sub_display,
            has_subtarget = has_sub,
            fields = ?fields,
            has_fields = has_fields,
            "{message}",
        ),
        LogLevel::Debug => tracing::event!(
            target: "wasmos.sql.extension",
            tracing::Level::DEBUG,
            extension.name = %ext,
            subtarget = %sub_display,
            has_subtarget = has_sub,
            fields = ?fields,
            has_fields = has_fields,
            "{message}",
        ),
        LogLevel::Info => tracing::event!(
            target: "wasmos.sql.extension",
            tracing::Level::INFO,
            extension.name = %ext,
            subtarget = %sub_display,
            has_subtarget = has_sub,
            fields = ?fields,
            has_fields = has_fields,
            "{message}",
        ),
        LogLevel::Warn => tracing::event!(
            target: "wasmos.sql.extension",
            tracing::Level::WARN,
            extension.name = %ext,
            subtarget = %sub_display,
            has_subtarget = has_sub,
            fields = ?fields,
            has_fields = has_fields,
            "{message}",
        ),
        LogLevel::Error => tracing::event!(
            target: "wasmos.sql.extension",
            tracing::Level::ERROR,
            extension.name = %ext,
            subtarget = %sub_display,
            has_subtarget = has_sub,
            fields = ?fields,
            has_fields = has_fields,
            "{message}",
        ),
    }
}

/// Build a `TypeMismatch` error whose message names the key, the
/// target type, and the raw value. Uniform shape across every typed
/// getter so a downstream operator sees the same diagnostic template.
/// Used for the parse-on-fallback path when the stored raw string
/// couldn't be coerced.
fn type_mismatch(key: &str, target: &str, raw: &str) -> ConfigError {
    ConfigError::TypeMismatch(format!(
        "config key '{key}': cannot parse '{raw}' as {target}",
    ))
}

/// Build a `TypeMismatch` error describing a typed-cell mismatch —
/// the caller asked for `target` but the stored cell was a different
/// [`ConfigValue`] variant. Diagnostic includes the actual variant
/// tag so an operator sees at a glance what the caller declared vs
/// what they asked for.
fn variant_mismatch(key: &str, target: &str, actual: &ConfigValue) -> ConfigError {
    ConfigError::TypeMismatch(format!(
        "config key '{key}': stored as {} but requested as {target}",
        variant_tag(actual),
    ))
}

/// Short textual tag for a [`ConfigValue`] variant, for use in
/// [`variant_mismatch`] diagnostics. Matches the JSON type names an
/// operator would recognize.
fn variant_tag(v: &ConfigValue) -> &'static str {
    match v {
        ConfigValue::String(_) => "string",
        ConfigValue::Bool(_) => "bool",
        ConfigValue::I64(_) => "i64",
        ConfigValue::U64(_) => "u64",
        ConfigValue::F64(_) => "f64",
        ConfigValue::Bytes(_) => "bytes",
        ConfigValue::List(_) => "list<string>",
    }
}

/// Parse-on-fallback for [`get_bool`](SqlHostServices::get_bool) when
/// the stored cell is a [`ConfigValue::String`]. Same accepted forms
/// as Stage 9c-2b: `true`/`false`/`1`/`0`/`yes`/`no`/`on`/`off`
/// (case-insensitive, whitespace-trimmed).
fn parse_bool_fallback(path: &str, raw: &str) -> Result<Option<bool>, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(Some(true)),
        "false" | "0" | "no" | "off" => Ok(Some(false)),
        _ => Err(type_mismatch(path, "bool", raw)),
    }
}

/// Parse-on-fallback for numeric getters when the stored cell is a
/// [`ConfigValue::String`]. Factored out because `get_i64` /
/// `get_u64` / `get_f64` share the exact same shape modulo the
/// target type.
fn parse_string_fallback<T: std::str::FromStr>(
    path: &str,
    raw: &str,
    target: &'static str,
) -> Result<Option<T>, ConfigError> {
    raw.trim()
        .parse::<T>()
        .map(Some)
        .map_err(|_| type_mismatch(path, target, raw))
}

/// Parse-on-fallback for [`get_bytes`](SqlHostServices::get_bytes)
/// when the stored cell is a [`ConfigValue::String`]. Expects
/// lowercase hex without a `0x` prefix; odd-length / non-hex input
/// surfaces [`ConfigError::TypeMismatch`].
fn parse_bytes_fallback(path: &str, raw: &str) -> Result<Option<Vec<u8>>, ConfigError> {
    let raw = raw.trim();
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Legacy-style test constructor — every value lands as a
    /// [`ConfigValue::String`], exercising the parse-on-fallback
    /// paths the typed getters keep for env-var + legacy-map
    /// integrations.
    fn services_with(pairs: &[(&str, &str)]) -> SqlHostServices {
        let mut map = HashMap::new();
        for (k, v) in pairs {
            map.insert((*k).to_string(), (*v).to_string());
        }
        SqlHostServices::with_string_config("test-ext", map)
    }

    /// Typed-cell test constructor — takes explicit
    /// [`ConfigValue`] variants so tests can prove typed cells
    /// short-circuit the fallback and prove wrong-variant reads
    /// surface `TypeMismatch` at the variant level rather than at
    /// parse time.
    fn services_with_typed(pairs: Vec<(&str, ConfigValue)>) -> SqlHostServices {
        let mut map = HashMap::new();
        for (k, v) in pairs {
            map.insert(k.to_string(), v);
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
        // must not panic. Filtering happens inside the `tracing`
        // facade — same shape the `log` facade had.
        svc.log(LogLevel::Info, "hello", None);
        svc.log(LogLevel::Warn, "hello", Some("subsystem"));
    }

    #[test]
    fn log_covers_every_level_variant() {
        // Every LogLevel arm expands a distinct `event!` invocation
        // (compile-time-static Level literal); this test proves each
        // one is well-formed at both compile time and runtime.
        let mut svc = SqlHostServices::new("test-ext");
        for level in [
            LogLevel::Trace,
            LogLevel::Debug,
            LogLevel::Info,
            LogLevel::Warn,
            LogLevel::Error,
        ] {
            svc.log(level, "coverage", None);
        }
    }

    #[test]
    fn log_fields_emits_structured_slice() {
        // With no subscriber attached the call site just proves the
        // event site is well-formed at runtime. Filtering + rendering
        // is the subscriber's job (out of scope here).
        let mut svc = SqlHostServices::new("test-ext");
        let fields = vec![
            LogField { key: "op".into(), value: "load".into() },
            LogField { key: "n".into(), value: "1".into() },
        ];
        svc.log_fields(LogLevel::Debug, "call", &fields);
        svc.log_fields(LogLevel::Debug, "empty", &[]);
    }

    // -----------------------------------------------------------------
    // Stage 9c-3 Part B — typed ConfigValue coverage.
    // -----------------------------------------------------------------

    #[test]
    fn typed_bool_cell_short_circuits_parse() {
        // Direct match on ConfigValue::Bool — no parse pass at all.
        // Also proves the string-only accepted-forms rule does NOT
        // apply to typed cells: only true/false are representable
        // as ConfigValue::Bool by construction.
        let mut svc = services_with_typed(vec![
            ("on", ConfigValue::Bool(true)),
            ("off", ConfigValue::Bool(false)),
        ]);
        assert_eq!(svc.get_bool("on").unwrap(), Some(true));
        assert_eq!(svc.get_bool("off").unwrap(), Some(false));
    }

    #[test]
    fn typed_i64_and_u64_cells_short_circuit_parse() {
        let mut svc = services_with_typed(vec![
            ("count", ConfigValue::I64(-42)),
            ("big", ConfigValue::U64(u64::MAX)),
        ]);
        assert_eq!(svc.get_i64("count").unwrap(), Some(-42));
        assert_eq!(svc.get_u64("big").unwrap(), Some(u64::MAX));
    }

    #[test]
    fn typed_i64_converts_to_u64_when_nonnegative() {
        let mut svc = services_with_typed(vec![
            ("ok", ConfigValue::I64(7)),
            ("neg", ConfigValue::I64(-1)),
        ]);
        assert_eq!(svc.get_u64("ok").unwrap(), Some(7));
        // Negative i64 → u64 request must surface TypeMismatch, not
        // silently wrap.
        assert!(matches!(
            svc.get_u64("neg"),
            Err(ConfigError::TypeMismatch(_)),
        ));
    }

    #[test]
    fn typed_u64_converts_to_i64_when_it_fits() {
        let mut svc = services_with_typed(vec![
            ("ok", ConfigValue::U64(7)),
            ("big", ConfigValue::U64(u64::MAX)),
        ]);
        assert_eq!(svc.get_i64("ok").unwrap(), Some(7));
        assert!(matches!(
            svc.get_i64("big"),
            Err(ConfigError::TypeMismatch(_)),
        ));
    }

    #[test]
    fn typed_f64_short_circuits_parse_and_accepts_int_coercion() {
        let mut svc = services_with_typed(vec![
            ("pi", ConfigValue::F64(3.14)),
            ("count", ConfigValue::I64(7)),
            ("big", ConfigValue::U64(9_000)),
        ]);
        assert_eq!(svc.get_f64("pi").unwrap(), Some(3.14));
        assert_eq!(svc.get_f64("count").unwrap(), Some(7.0));
        assert_eq!(svc.get_f64("big").unwrap(), Some(9_000.0));
    }

    #[test]
    fn typed_bytes_cell_short_circuits_hex_parse() {
        let mut svc = services_with_typed(vec![(
            "raw",
            ConfigValue::Bytes(vec![0xde, 0xad]),
        )]);
        assert_eq!(svc.get_bytes("raw").unwrap(), Some(vec![0xde, 0xad]));
    }

    #[test]
    fn typed_list_cell_short_circuits_comma_split() {
        // Typed list carries the exact strings, including elements
        // with commas — which the comma-split fallback would lose.
        let mut svc = services_with_typed(vec![(
            "hosts",
            ConfigValue::List(vec!["a,b".into(), "c".into()]),
        )]);
        assert_eq!(
            svc.get_string_list("hosts").unwrap(),
            Some(vec!["a,b".to_string(), "c".to_string()]),
        );
    }

    #[test]
    fn typed_cell_wrong_variant_surfaces_type_mismatch() {
        // `strict` was declared as a bool; `get_i64` must reject it
        // at the variant level (no parse pass — the error message
        // reflects the stored-vs-requested variant tags).
        let mut svc = services_with_typed(vec![
            ("strict", ConfigValue::Bool(true)),
            ("count", ConfigValue::I64(3)),
        ]);
        let err = svc.get_i64("strict").unwrap_err();
        match err {
            ConfigError::TypeMismatch(msg) => {
                assert!(msg.contains("strict"), "msg was: {msg}");
                assert!(msg.contains("i64"), "msg was: {msg}");
                assert!(msg.contains("bool"), "msg was: {msg}");
                // The variant-mismatch template says "stored as X but
                // requested as Y" — not "cannot parse".
                assert!(
                    msg.contains("stored as"),
                    "expected variant-mismatch template; msg was: {msg}",
                );
            }
            other => panic!("expected TypeMismatch, got {other:?}"),
        }
        assert!(matches!(
            svc.get_bool("count"),
            Err(ConfigError::TypeMismatch(_)),
        ));
    }

    #[test]
    fn get_string_rejects_typed_variants_with_type_mismatch() {
        // A caller that declared `port` as an integer + then asked
        // for its string form gets TypeMismatch — silently
        // stringifying the number would erase the typed contract.
        let mut svc = services_with_typed(vec![
            ("port", ConfigValue::I64(5432)),
            ("greeting", ConfigValue::String("hello".into())),
        ]);
        assert!(matches!(
            svc.get_string("port"),
            Err(ConfigError::TypeMismatch(_)),
        ));
        assert_eq!(
            svc.get_string("greeting").unwrap(),
            Some("hello".to_string()),
        );
    }

    #[test]
    fn mixed_typed_and_string_cells_coexist() {
        // Real-world shape: the JSON body declares a bool + a number
        // typed, and an env-var-derived string cell coexists. Every
        // getter still works via variant match OR string fallback.
        let mut svc = services_with_typed(vec![
            ("strict", ConfigValue::Bool(true)),
            ("port", ConfigValue::I64(5432)),
            ("legacy_flag", ConfigValue::String("yes".into())),
            ("legacy_count", ConfigValue::String("11".into())),
        ]);
        assert_eq!(svc.get_bool("strict").unwrap(), Some(true));
        assert_eq!(svc.get_i64("port").unwrap(), Some(5432));
        // String-cell parse-on-fallback still works.
        assert_eq!(svc.get_bool("legacy_flag").unwrap(), Some(true));
        assert_eq!(svc.get_i64("legacy_count").unwrap(), Some(11));
    }

    #[test]
    fn nested_exec_and_query_return_unavailable_by_default() {
        let mut svc = SqlHostServices::new("test-ext");
        assert!(svc.query("SELECT 1").is_err());
        assert!(svc.nested_exec("SELECT 1").is_err());
    }
}
