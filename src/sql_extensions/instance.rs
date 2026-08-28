//! [`ExtensionInstance`] — a discovered / loaded WASM-authored DuckDB
//! extension.
//!
//! ## Stage 9c-2a shape (still holds)
//!
//! This module carries only the **discovery metadata** the boot walk
//! produces: the extension name (from the config-provider spec or
//! derived from the `.wasm` filename), the on-disk path, the file
//! size, and the caller-provided [`ExtensionConfig`]. NO
//! `wasmtime::Store` is created; NO ducklink `load_component` is
//! called. `install_extensions()` on the SqlService iterates this list
//! and logs — proving the discovery path threads end-to-end without
//! ducklink dragging live-wasm instantiation into the boot critical
//! path.
//!
//! ## Stage 9c-2b evolution
//!
//! Grew [`ExtensionConfig`] into a typed record with a
//! `config_map` and threaded it through to
//! [`SqlHostServices`](super::SqlHostServices) via [`Self::services`].
//! Stage 9c-2a's `Ok(None)` getters became real map lookups; the
//! config-provider slot in [`super::discover`] populates the map from
//! the JSON `sql_extensions` array (see
//! [`super::config`](crate::sql_extensions::config)).
//!
//! ## Stage 9c-3 evolution (this stage, Part B)
//!
//! `config_map` becomes
//! `HashMap<String, `[`ConfigValue`](super::ConfigValue)`>` — the JSON
//! parser types cells at load time so [`SqlHostServices`]' typed
//! getters pattern-match the variant instead of re-parsing on every
//! read. String cells still parse as a fallback so env-var and legacy
//! integrations keep working (see [`super::config`] for the
//! typed-when-possible-parse-on-fallback rule).
//!
//! ## Stage 9c-2c evolution
//!
//! Grows further to hold:
//!
//! ```ignore
//! store: Mutex<wasmtime::Store<SqlHostServices>>,
//! ducklink: ducklink_runtime::ExtensionInstance,
//! ```
//!
//! `load()` will then call
//! `ducklink_runtime::load_component(engine, component, wasi, services,
//!  callback_registry, name)`. The `Mutex` is per-instance (not global)
//! so unrelated extensions don't serialize; DuckDB callbacks acquire
//! it via `try_lock()` to prevent re-entrancy deadlock.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::config::ConfigValue;
use super::{ExtensionError, SqlHostServices};

/// Configuration a caller hands an extension at load time.
///
/// - `name` — optional caller-supplied name. When present, overrides
///   the file-stem-derived name; the configuration-provider slot uses
///   this to keep names stable across path renames.
/// - `principal` — who requested this extension load. Threaded into
///   log-record + audit-entry targets in a follow-up observability
///   pass; recorded here to keep the boundary stable.
/// - `config_map` — key → [`ConfigValue`] map handed to
///   [`SqlHostServices`](super::SqlHostServices) via [`Self::services`].
///   Values feed the ducklink `duckdb-extension-config.get-*` surface;
///   Stage 9c-3 types cells at load time so typed getters pattern-
///   match the variant instead of re-parsing on every read.
///   A [`ConfigValue::String`] cell still parses on read as a
///   fallback so env-var and legacy string↔string integrations keep
///   working; wrong-type reads on typed cells surface
///   [`ConfigError::TypeMismatch`](ducklink_runtime::extension::ConfigError::TypeMismatch).
#[derive(Debug, Clone, Default)]
pub struct ExtensionConfig {
    /// Extension name override. `None` falls back to the `.wasm`
    /// file stem in [`ExtensionInstance::load`].
    pub name: Option<String>,
    /// Principal that requested this extension load. Threaded into
    /// log-record + audit-entry targets in a follow-up observability
    /// pass; unused operationally today beyond being carried through.
    pub principal: Option<String>,
    /// Key → [`ConfigValue`] map handed to the extension. See
    /// [`super::config::ConfigValue`] for the variant catalog + the
    /// typed-when-possible / parse-on-fallback rule for string cells.
    pub config_map: HashMap<String, ConfigValue>,
}

impl ExtensionConfig {
    /// Number of configured keys. Feeds the `config_keys=N` payload
    /// on the `sql.extensions.discovered` boot event.
    pub fn key_count(&self) -> usize {
        self.config_map.len()
    }
}

/// A discovered WASM extension. Stage 9c-2a/b hold only discovery
/// metadata + the typed config; live wasm state lands in Stage 9c-2c.
#[derive(Debug)]
pub struct ExtensionInstance {
    /// Extension name — either the caller-supplied
    /// [`ExtensionConfig::name`] or the file stem when none was
    /// supplied. Also the `target` prefix on log records emitted by
    /// [`SqlHostServices`].
    name: String,
    /// Absolute path the boot walk found this extension at.
    path: PathBuf,
    /// File size at discovery time. Useful for the eventual
    /// `wasmos.system.sql_extensions` projection.
    size_bytes: u64,
    /// Caller-provided config. Retained across `load()` so Stage
    /// 9c-2b can hand a fresh [`SqlHostServices`] to callers via
    /// [`Self::services`] with the config already populated.
    config: ExtensionConfig,
}

impl ExtensionInstance {
    /// Discover an extension at `path`. Verifies the file exists and
    /// reads its metadata; DOES NOT load the wasm component (Stage
    /// 9c-2c concern).
    ///
    /// Name resolution:
    /// - If `config.name` is set to a non-empty value, use it.
    /// - Otherwise, derive from the path's file stem — for
    ///   `/opt/wasmos/extensions/reverse.wasm` the name is `reverse`.
    /// - If the stem is missing or non-UTF-8, `"unnamed"` is used
    ///   and a debug log records the coarser identity.
    pub fn load(
        path: impl Into<PathBuf>,
        config: ExtensionConfig,
    ) -> Result<Self, ExtensionError> {
        let path = path.into();
        let meta = std::fs::metadata(&path).map_err(|e| {
            ExtensionError::NotFound(format!("{}: {e}", path.display()))
        })?;
        if !meta.is_file() {
            return Err(ExtensionError::LoadFailed(format!(
                "not a regular file: {}",
                path.display()
            )));
        }
        let name = config
            .name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                path.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string())
            })
            .unwrap_or_else(|| {
                log::debug!(
                    target: "wasmos.sql.extension",
                    "extension path has no usable stem, defaulting to 'unnamed': {}",
                    path.display(),
                );
                "unnamed".to_string()
            });
        Ok(Self {
            name,
            path,
            size_bytes: meta.len(),
            config,
        })
    }

    /// Extension name — the log-record target suffix and the key
    /// under which registrations land into DuckDB.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// On-disk path the extension was discovered at.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// File size in bytes at discovery time.
    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    /// The [`ExtensionConfig`] the caller passed at [`Self::load`].
    /// Stable public accessor — Stage 9c-3's audit projection reads
    /// principal + config-key count from here.
    pub fn config(&self) -> &ExtensionConfig {
        &self.config
    }

    /// Build a fresh [`SqlHostServices`] backed by this extension's
    /// name + config map. Stage 9c-2c hands the returned sink to
    /// wasmtime via `Store::new`; 9c-2b callers use it to prove
    /// configuration flows end-to-end into the getters without any
    /// live wasm.
    ///
    /// Cheap — the map is cloned per call because ducklink's
    /// `ExtensionServices` sink takes ownership (moves into the
    /// wasmtime store).
    pub fn services(&self) -> SqlHostServices {
        SqlHostServices::with_config(self.name.clone(), self.config.config_map.clone())
    }
}

/// ADR-0029 Phase 4.3.a — bridge to the portable
/// [`wasmos_sql::SqlExtensionLifecycle`] trait so `SqlService` (which
/// now lives in the wasmtime-free `wasmos-sql` crate) can hold
/// registered extensions without naming the wasmtime-coupled
/// concrete type. Every existing
/// `SqlService::register_extension(instance)` /
/// `with_extensions(vec![...])` call site keeps working: the caller
/// wraps the concrete `ExtensionInstance` in `Arc::new(...)` and the
/// resulting `Arc<ExtensionInstance>` coerces to
/// `Arc<dyn SqlExtensionLifecycle>` at the API boundary.
impl wasmos_sql::SqlExtensionLifecycle for ExtensionInstance {
    fn name(&self) -> &str {
        ExtensionInstance::name(self)
    }

    fn path(&self) -> &Path {
        ExtensionInstance::path(self)
    }

    fn size_bytes(&self) -> u64 {
        ExtensionInstance::size_bytes(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_stub_wasm(tmp: &Path, name: &str) -> PathBuf {
        let p = tmp.join(name);
        // Just a byte payload — Stage 9c-2a/b don't parse the file;
        // Stage 9c-2c's `load_component` will start rejecting non-
        // components with a ducklink error.
        std::fs::write(&p, b"\x00asm\x01\x00\x00\x00placeholder-for-9c-2b").unwrap();
        p
    }

    #[test]
    fn load_records_metadata_from_disk() {
        let tmp = std::env::temp_dir();
        let path = write_stub_wasm(&tmp, "wasmos-9c2b-loadmeta.wasm");
        let inst = ExtensionInstance::load(&path, ExtensionConfig::default())
            .expect("load");
        assert_eq!(inst.name(), "wasmos-9c2b-loadmeta");
        assert_eq!(inst.path(), path);
        assert!(inst.size_bytes() > 0);
        assert_eq!(inst.config().key_count(), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_missing_file_returns_not_found() {
        let missing = std::env::temp_dir().join("wasmos-9c2b-does-not-exist.wasm");
        let err = ExtensionInstance::load(&missing, ExtensionConfig::default())
            .expect_err("expected NotFound");
        assert!(matches!(err, ExtensionError::NotFound(_)));
    }

    #[test]
    fn load_directory_rejected_as_load_failed() {
        // A directory satisfies "path exists" but not "is a regular
        // file"; must not be treated as a valid extension.
        let dir = std::env::temp_dir().join("wasmos-9c2b-dir-check");
        std::fs::create_dir_all(&dir).unwrap();
        let err = ExtensionInstance::load(&dir, ExtensionConfig::default())
            .expect_err("expected LoadFailed");
        assert!(matches!(err, ExtensionError::LoadFailed(_)));
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn config_name_overrides_file_stem() {
        let tmp = std::env::temp_dir();
        let path = write_stub_wasm(&tmp, "wasmos-9c2b-nameoverride.wasm");
        let mut cfg = ExtensionConfig::default();
        cfg.name = Some("custom-name".to_string());
        let inst = ExtensionInstance::load(&path, cfg).expect("load");
        assert_eq!(inst.name(), "custom-name");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn services_carries_config_map_forward() {
        let tmp = std::env::temp_dir();
        let path = write_stub_wasm(&tmp, "wasmos-9c3-services.wasm");
        let mut cfg = ExtensionConfig::default();
        cfg.config_map
            .insert("greeting".into(), ConfigValue::String("hello".into()));
        let inst = ExtensionInstance::load(&path, cfg).expect("load");
        let _ = std::fs::remove_file(&path);
        // Sink is a fresh clone per call — mutating one does not
        // affect subsequent .services() calls.
        let mut svc = inst.services();
        use ducklink_runtime::extension::ExtensionServices;
        assert_eq!(
            svc.get_string("greeting").expect("get_string"),
            Some("hello".to_string()),
        );
        assert!(svc.get_string("missing").expect("get_string").is_none());
    }
}
