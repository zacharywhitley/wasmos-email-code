//! [`ExtensionInstance`] — a discovered / loaded WASM-authored DuckDB
//! extension.
//!
//! ## Stage 9c-2a shape (placeholder)
//!
//! This stage holds only the **discovery metadata** the boot walk
//! produces: the extension name (derived from the `.wasm` filename),
//! the on-disk path, the file size, and the [`ExtensionConfig`] the
//! caller passed. NO `wasmtime::Store` is created; NO ducklink
//! `load_component` is called. `install_extensions()` on the
//! SqlService iterates this list and logs — proving the discovery
//! path threads end-to-end without ducklink dragging live-wasm
//! instantiation into the boot critical path.
//!
//! ## Stage 9c-2b evolution
//!
//! Grows to hold:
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
//!
//! ## Stage 9c-2c evolution
//!
//! Adds a `dispatch_scalar()` method wrapping ducklink's
//! `ExtensionInstance::dispatch_scalar()`; `SqlService::install_
//! extensions()` uses this to bind each scalar registration onto the
//! owned `duckdb::Connection` via
//! `Connection::create_scalar_function()`.

use std::path::{Path, PathBuf};

use super::ExtensionError;

/// Configuration a caller hands an extension at load time.
///
/// Stage 9c-2a keeps this shape open-ended (no fields consumed yet)
/// so the type is stable across 9c-2b/c evolution. Stage 9c-2b
/// populates `SqlHostServices` from typed values under `values`;
/// `principal` is threaded so log records + audit entries know who
/// requested the extension load.
#[derive(Debug, Clone, Default)]
pub struct ExtensionConfig {
    /// Principal that requested this extension load. Falls into log
    /// record `target` prefixes in Stage 9c-2b; unused in 9c-2a.
    pub principal: Option<String>,
}

/// A discovered WASM extension. Stage 9c-2a holds only discovery
/// metadata; live wasm state lands in Stage 9c-2b.
#[derive(Debug)]
pub struct ExtensionInstance {
    /// Extension name. Derived from the `.wasm` file stem when
    /// [`load`](Self::load) is used. Also the `target` prefix on log
    /// records emitted by [`SqlHostServices`](super::SqlHostServices).
    name: String,
    /// Absolute path the boot walk found this extension at.
    path: PathBuf,
    /// File size at discovery time. Useful for the eventual
    /// `wasmos.system.sql_extensions` projection.
    size_bytes: u64,
    /// Caller-provided config. Retained across `load()` so Stage
    /// 9c-2b can consume it when populating the `SqlHostServices`.
    #[allow(dead_code)]
    config: ExtensionConfig,
}

impl ExtensionInstance {
    /// Discover an extension at `path`. Verifies the file exists and
    /// reads its metadata; DOES NOT load the wasm component (Stage
    /// 9c-2b concern).
    ///
    /// The derived `name` is the path's file stem — for
    /// `/opt/wasmos/extensions/reverse.wasm` the name is `reverse`.
    /// If the stem is missing or non-UTF-8, `"unnamed"` is used and a
    /// debug log records the coarser identity.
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
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_stub_wasm(tmp: &Path, name: &str) -> PathBuf {
        let p = tmp.join(name);
        // Just a byte payload — Stage 9c-2a doesn't parse the file;
        // Stage 9c-2b's `load_component` will start rejecting non-
        // components with a ducklink error.
        std::fs::write(&p, b"\x00asm\x01\x00\x00\x00placeholder-for-9c-2a").unwrap();
        p
    }

    #[test]
    fn load_records_metadata_from_disk() {
        let tmp = std::env::temp_dir();
        let path = write_stub_wasm(&tmp, "wasmos-9c2a-loadmeta.wasm");
        let inst = ExtensionInstance::load(&path, ExtensionConfig::default())
            .expect("load");
        assert_eq!(inst.name(), "wasmos-9c2a-loadmeta");
        assert_eq!(inst.path(), path);
        assert!(inst.size_bytes() > 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_missing_file_returns_not_found() {
        let missing = std::env::temp_dir().join("wasmos-9c2a-does-not-exist.wasm");
        let err = ExtensionInstance::load(&missing, ExtensionConfig::default())
            .expect_err("expected NotFound");
        assert!(matches!(err, ExtensionError::NotFound(_)));
    }

    #[test]
    fn load_directory_rejected_as_load_failed() {
        // A directory satisfies "path exists" but not "is a regular
        // file"; must not be treated as a valid extension.
        let dir = std::env::temp_dir().join("wasmos-9c2a-dir-check");
        std::fs::create_dir_all(&dir).unwrap();
        let err = ExtensionInstance::load(&dir, ExtensionConfig::default())
            .expect_err("expected LoadFailed");
        assert!(matches!(err, ExtensionError::LoadFailed(_)));
        let _ = std::fs::remove_dir(&dir);
    }
}
