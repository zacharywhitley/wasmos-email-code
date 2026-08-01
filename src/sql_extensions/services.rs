//! `SqlHostServices` — the wasmos-side `ExtensionServices` sink.
//!
//! `ducklink-runtime`'s wasm-extension loader hands each guest a
//! `Box<dyn ExtensionServices>` — the trait a scalar/table/aggregate
//! extension calls back into for config lookup + logging + (in the
//! full trait) nested SQL execution. This module provides wasmos's
//! implementation.
//!
//! ## Stage 9c-2a scope
//!
//! Every method returns a **sensible default**, not `unimplemented!()`.
//! Panicking mid-`load()` corrupts the wasm store per the ducklink
//! audit; safer to short-circuit config lookups to "no such key"
//! (`Ok(None)` / `Ok(vec![])`) and route logs through the standard
//! `log` crate. Stage 9c-2b turns config into a real HashMap-backed
//! lookup; Stage 9c-2d (optional) wires `query`/`nested_exec` via a
//! sibling DuckDB connection.
//!
//! ## Concurrency
//!
//! `ExtensionServices: Send` (not `Sync`) — one boxed sink lives
//! inside each extension's `wasmtime::Store`. The store itself is
//! guarded by a per-extension `Mutex` on `ExtensionInstance` so
//! concurrent DuckDB callbacks into the SAME extension serialize;
//! callbacks into DIFFERENT extensions run in parallel.

use ducklink_runtime::extension::{ConfigError, ExtensionServices, LogField, LogLevel};

/// The wasmos implementation of `ExtensionServices`. Stage 9c-2a
/// carries only the extension's name (for log target attribution);
/// Stage 9c-2b adds a `config: HashMap<String, ConfigVal>` field
/// populated from the [`ExtensionConfig`](super::ExtensionConfig)
/// passed at load time.
pub struct SqlHostServices {
    /// Extension name — surfaces as the `target` on emitted log
    /// records so operators can filter `wasmos.sql.extension.<name>`.
    extension_name: String,
}

impl SqlHostServices {
    /// Construct a sink for `extension_name`. Called once per
    /// extension by the load path; the returned box moves into
    /// wasmtime's `Store` and stays there for the extension's
    /// lifetime.
    pub fn new(extension_name: impl Into<String>) -> Self {
        Self {
            extension_name: extension_name.into(),
        }
    }

    /// Extension name backing this sink. Test-only accessor.
    pub fn extension_name(&self) -> &str {
        &self.extension_name
    }
}

impl ExtensionServices for SqlHostServices {
    /// Provider version advertised to the guest. Guests may probe
    /// this early during `load()` to gate feature use.
    fn provider_version(&mut self) -> Result<String, ConfigError> {
        Ok(format!("wasmos-runtime/{}", env!("CARGO_PKG_VERSION")))
    }

    /// Stage 9c-2a: no keys registered. Guest treats an empty list
    /// as "provider offers no config to me."
    fn list_keys(&mut self, _prefix: Option<&str>) -> Result<Vec<String>, ConfigError> {
        Ok(Vec::new())
    }

    /// Stage 9c-2a: every config lookup misses. Guest interprets
    /// `Ok(None)` as "use built-in default"; safer than panicking
    /// on an unset key because guests probe opportunistically.
    fn get_string(&mut self, _path: &str) -> Result<Option<String>, ConfigError> {
        Ok(None)
    }

    fn get_bool(&mut self, _path: &str) -> Result<Option<bool>, ConfigError> {
        Ok(None)
    }

    fn get_i64(&mut self, _path: &str) -> Result<Option<i64>, ConfigError> {
        Ok(None)
    }

    fn get_u64(&mut self, _path: &str) -> Result<Option<u64>, ConfigError> {
        Ok(None)
    }

    fn get_f64(&mut self, _path: &str) -> Result<Option<f64>, ConfigError> {
        Ok(None)
    }

    fn get_bytes(&mut self, _path: &str) -> Result<Option<Vec<u8>>, ConfigError> {
        Ok(None)
    }

    fn get_string_list(
        &mut self,
        _path: &str,
    ) -> Result<Option<Vec<String>>, ConfigError> {
        Ok(None)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_version_reports_crate_version() {
        let mut svc = SqlHostServices::new("test-ext");
        let v = svc.provider_version().expect("provider_version");
        assert!(v.starts_with("wasmos-runtime/"));
        assert!(v.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn all_config_getters_return_none() {
        let mut svc = SqlHostServices::new("test-ext");
        assert_eq!(svc.get_string("anything").unwrap(), None);
        assert_eq!(svc.get_bool("anything").unwrap(), None);
        assert_eq!(svc.get_i64("anything").unwrap(), None);
        assert_eq!(svc.get_u64("anything").unwrap(), None);
        assert_eq!(svc.get_f64("anything").unwrap(), None);
        assert_eq!(svc.get_bytes("anything").unwrap(), None);
        assert_eq!(svc.get_string_list("anything").unwrap(), None);
    }

    #[test]
    fn list_keys_is_empty() {
        let mut svc = SqlHostServices::new("test-ext");
        assert!(svc.list_keys(None).unwrap().is_empty());
        assert!(svc.list_keys(Some("prefix.")).unwrap().is_empty());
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
