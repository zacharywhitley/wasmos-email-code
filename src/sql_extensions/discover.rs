//! Boot-time discovery of WASM-authored SQL extensions.
//!
//! Stage 9c-2a: env-var driven only.
//!
//! Reads [`EXTENSIONS_ENV_VAR`] as a `:` (Unix) / `;` (Windows) list
//! of `.wasm` file paths, verifies each entry exists, and returns an
//! [`ExtensionInstance`] per successful entry. Errors for individual
//! entries are logged and skipped; the walk itself never fails. This
//! matches `discover_configuration()`'s "log + fall through" contract
//! for missing / broken slots.
//!
//! Stage 9c-2b will grow a second slot: a `sql.extensions[]` key on
//! the configuration-provider output (typed, signed, audited). Env-
//! var stays as the operator-override slot for local development.

use std::path::PathBuf;

use crate::configuration::BootContext;

use super::{ExtensionConfig, ExtensionInstance};

/// Environment variable read by the discovery walk. Value is a
/// platform-appropriate PATH-style list of `.wasm` file paths (`:`
/// on Unix, `;` on Windows). Empty / unset means "no extensions."
pub const EXTENSIONS_ENV_VAR: &str = "WASMOS_SQL_EXTENSIONS_PATH";

/// One recorded outcome of trying to load a discovered extension. The
/// bootstrap uses `Vec<DiscoveredExtension>` to distinguish "the walk
/// tried these paths" from "these instances installed cleanly" — a
/// missing / broken file lands as a `Failed` outcome so operators can
/// see it in the boot record without the whole boot failing.
#[derive(Debug)]
pub enum DiscoveredExtension {
    /// The path loaded to a usable [`ExtensionInstance`].
    Loaded(ExtensionInstance),
    /// The path failed to load. Message is diagnostic-only; the walk
    /// continues with subsequent paths.
    Failed { path: PathBuf, reason: String },
}

impl DiscoveredExtension {
    /// True iff this entry produced a usable extension.
    pub fn is_loaded(&self) -> bool {
        matches!(self, DiscoveredExtension::Loaded(_))
    }

    /// Path this entry corresponds to (loaded or failed).
    pub fn path(&self) -> &std::path::Path {
        match self {
            DiscoveredExtension::Loaded(inst) => inst.path(),
            DiscoveredExtension::Failed { path, .. } => path.as_path(),
        }
    }
}

/// Walk [`EXTENSIONS_ENV_VAR`] and produce one entry per candidate
/// path. Missing env var → empty vec (no extensions requested is the
/// default posture). Empty env var → empty vec (operator explicitly
/// cleared the slot). Every path attempt lands as a
/// [`DiscoveredExtension`] whether it loaded or failed, so the boot
/// record can surface the whole walk.
///
/// `ctx` is threaded through so a future config-provider-backed slot
/// can key off `system_id` / `environment_hints`; the env-var slot
/// itself doesn't consult it yet.
pub fn discover_sql_extensions(ctx: &BootContext) -> Vec<DiscoveredExtension> {
    let _ = ctx; // reserved for the config-provider slot (Stage 9c-2b).
    let raw = match std::env::var(EXTENSIONS_ENV_VAR) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    if raw.trim().is_empty() {
        return Vec::new();
    }

    // std::env::split_paths handles Unix (`:`) and Windows (`;`) and
    // trims surrounding whitespace correctly for a PATH-style var.
    std::env::split_paths(&raw)
        .filter(|p| !p.as_os_str().is_empty())
        .map(|path| match ExtensionInstance::load(&path, ExtensionConfig::default()) {
            Ok(inst) => DiscoveredExtension::Loaded(inst),
            Err(e) => {
                log::warn!(
                    target: "wasmos.sql.extension",
                    "skipping extension path {}: {e}",
                    path.display(),
                );
                DiscoveredExtension::Failed {
                    path,
                    reason: e.to_string(),
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Env-var mutation in a multithreaded test process is racy; a
    // per-file mutex serializes THIS module's tests. Other test files
    // that mutate other env vars stay parallelizable.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn with_env<F, R>(val: Option<&str>, f: F) -> R
    where
        F: FnOnce() -> R,
    {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var(EXTENSIONS_ENV_VAR).ok();
        // SAFETY: env mutation is inherently unsafe in a multithreaded
        // process; the ENV_LOCK above serializes with sibling tests
        // touching the same key.
        match val {
            Some(v) => unsafe { std::env::set_var(EXTENSIONS_ENV_VAR, v) },
            None => unsafe { std::env::remove_var(EXTENSIONS_ENV_VAR) },
        }
        let out = f();
        match prev {
            Some(v) => unsafe { std::env::set_var(EXTENSIONS_ENV_VAR, v) },
            None => unsafe { std::env::remove_var(EXTENSIONS_ENV_VAR) },
        }
        out
    }

    fn probe_ctx() -> BootContext {
        BootContext {
            system_id: "sys-9c2a-test".into(),
            environment_hints: Vec::new(),
        }
    }

    #[test]
    fn unset_env_returns_empty() {
        let discovered = with_env(None, || discover_sql_extensions(&probe_ctx()));
        assert!(discovered.is_empty());
    }

    #[test]
    fn empty_env_returns_empty() {
        let discovered = with_env(Some(""), || discover_sql_extensions(&probe_ctx()));
        assert!(discovered.is_empty());
    }

    #[test]
    fn missing_path_lands_as_failed_entry() {
        let missing = "/definitely/not/here/wasmos-ext.wasm";
        let discovered =
            with_env(Some(missing), || discover_sql_extensions(&probe_ctx()));
        assert_eq!(discovered.len(), 1);
        assert!(!discovered[0].is_loaded());
        assert_eq!(discovered[0].path(), std::path::Path::new(missing));
    }

    #[test]
    fn existing_path_lands_as_loaded_entry() {
        let path = std::env::temp_dir().join("wasmos-9c2a-disc-existing.wasm");
        std::fs::write(&path, b"placeholder").unwrap();
        let path_str = path.to_string_lossy().into_owned();
        let discovered =
            with_env(Some(&path_str), || discover_sql_extensions(&probe_ctx()));
        let _ = std::fs::remove_file(&path);
        assert_eq!(discovered.len(), 1);
        assert!(discovered[0].is_loaded());
    }
}
