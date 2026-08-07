//! Boot-time discovery of WASM-authored SQL extensions.
//!
//! Two slots, walked in this order:
//!
//! 1. **Configuration-provider slot** (added in Stage 9c-2b) — a
//!    `sql_extensions[]` array on the configuration-provider's JSON
//!    body. Entries carry `{name, path, config}` where `config` is
//!    the string↔string map handed to
//!    [`SqlHostServices`](super::SqlHostServices) via
//!    [`ExtensionInstance::services`](super::ExtensionInstance::services).
//!    See [`super::config`](crate::sql_extensions::config) for the
//!    JSON schema + parser.
//!
//! 2. **Env-var operator-override slot** — [`EXTENSIONS_ENV_VAR`],
//!    a `:` (Unix) / `;` (Windows) list of `.wasm` file paths.
//!    Extensions discovered here land with an empty config map — the
//!    env-var shape has no key/value expression. Env-var entries are
//!    additive to the config-provider slot; nothing removes.
//!
//! Errors for individual entries are logged and skipped as
//! [`DiscoveredExtension::Failed`]; the walk itself never fails.
//! Matches `discover_configuration()`'s "log + fall through" contract
//! for missing / broken slots.

use std::collections::HashSet;
use std::path::PathBuf;

use crate::configuration::BootContext;

use super::config::SqlExtensionSpec;
use super::{ExtensionConfig, ExtensionInstance};

/// Environment variable read by the discovery walk. Value is a
/// platform-appropriate PATH-style list of `.wasm` file paths (`:`
/// on Unix, `;` on Windows). Empty / unset means "no extensions from
/// this slot." Extensions discovered via env-var land with an empty
/// `config_map` — the env-var shape has no key/value expression.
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

/// Walk both slots — the configuration-provider `provider_specs`
/// (Stage 9c-2b addition) first, then [`EXTENSIONS_ENV_VAR`] as the
/// operator-override tail. Returns one entry per candidate path;
/// duplicate paths across slots are deduplicated (config-provider
/// wins, since it carries a config map).
///
/// `ctx` is threaded through so a future config-provider-backed slot
/// can key off `system_id` / `environment_hints`; today the two
/// slots don't consult it. Passing it keeps the signature stable for
/// Stage 9c-3.
pub fn discover_sql_extensions(
    ctx: &BootContext,
    provider_specs: &[SqlExtensionSpec],
) -> Vec<DiscoveredExtension> {
    let _ = ctx; // reserved for Stage 9c-3's per-context filtering.
    let mut out = Vec::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();

    // Slot 1 — configuration-provider. Wins on path collision with
    // the env-var slot because its ExtensionConfig carries a real
    // config_map.
    for spec in provider_specs {
        let path = spec.path.clone();
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        seen_paths.insert(canonical);
        let mut cfg = ExtensionConfig::default();
        cfg.name = Some(spec.name.clone());
        cfg.config_map = spec.config.clone();
        match ExtensionInstance::load(&path, cfg) {
            Ok(inst) => out.push(DiscoveredExtension::Loaded(inst)),
            Err(e) => {
                log::warn!(
                    target: "wasmos.sql.extension",
                    "skipping config-provider extension path {}: {e}",
                    path.display(),
                );
                out.push(DiscoveredExtension::Failed {
                    path,
                    reason: e.to_string(),
                });
            }
        }
    }

    // Slot 2 — env-var operator override. Additive to slot 1; drops
    // paths already discovered in slot 1 so we don't double-load an
    // extension whose config-provider entry already landed.
    let raw = match std::env::var(EXTENSIONS_ENV_VAR) {
        Ok(v) => v,
        Err(_) => return out,
    };
    if raw.trim().is_empty() {
        return out;
    }
    // std::env::split_paths handles Unix (`:`) and Windows (`;`) and
    // trims surrounding whitespace correctly for a PATH-style var.
    for path in std::env::split_paths(&raw).filter(|p| !p.as_os_str().is_empty()) {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        if !seen_paths.insert(canonical) {
            log::debug!(
                target: "wasmos.sql.extension",
                "env-var extension path {} already discovered via configuration-provider; skipping",
                path.display(),
            );
            continue;
        }
        match ExtensionInstance::load(&path, ExtensionConfig::default()) {
            Ok(inst) => out.push(DiscoveredExtension::Loaded(inst)),
            Err(e) => {
                log::warn!(
                    target: "wasmos.sql.extension",
                    "skipping env-var extension path {}: {e}",
                    path.display(),
                );
                out.push(DiscoveredExtension::Failed {
                    path,
                    reason: e.to_string(),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::config::ConfigValue;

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
            system_id: "sys-9c2b-test".into(),
            environment_hints: Vec::new(),
        }
    }

    fn write_stub_wasm(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(name);
        std::fs::write(&p, b"placeholder-for-9c-2b").unwrap();
        p
    }

    #[test]
    fn unset_env_and_no_specs_returns_empty() {
        let discovered =
            with_env(None, || discover_sql_extensions(&probe_ctx(), &[]));
        assert!(discovered.is_empty());
    }

    #[test]
    fn empty_env_returns_empty() {
        let discovered =
            with_env(Some(""), || discover_sql_extensions(&probe_ctx(), &[]));
        assert!(discovered.is_empty());
    }

    #[test]
    fn missing_env_path_lands_as_failed_entry() {
        let missing = "/definitely/not/here/wasmos-9c2b-ext.wasm";
        let discovered = with_env(Some(missing), || {
            discover_sql_extensions(&probe_ctx(), &[])
        });
        assert_eq!(discovered.len(), 1);
        assert!(!discovered[0].is_loaded());
        assert_eq!(discovered[0].path(), std::path::Path::new(missing));
    }

    #[test]
    fn existing_env_path_lands_as_loaded_entry_with_empty_config() {
        let path = write_stub_wasm("wasmos-9c2b-disc-env.wasm");
        let path_str = path.to_string_lossy().into_owned();
        let discovered = with_env(Some(&path_str), || {
            discover_sql_extensions(&probe_ctx(), &[])
        });
        let _ = std::fs::remove_file(&path);
        assert_eq!(discovered.len(), 1);
        assert!(discovered[0].is_loaded());
        match &discovered[0] {
            DiscoveredExtension::Loaded(inst) => {
                assert_eq!(inst.config().key_count(), 0);
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn provider_spec_populates_config_map() {
        let path = write_stub_wasm("wasmos-9c2b-disc-spec.wasm");
        let mut config = std::collections::HashMap::new();
        config.insert(
            "greeting".to_string(),
            ConfigValue::String("hello".to_string()),
        );
        let spec = SqlExtensionSpec {
            name: "my-ext".into(),
            path: path.clone(),
            config,
        };
        let discovered = with_env(None, || {
            discover_sql_extensions(&probe_ctx(), &[spec])
        });
        let _ = std::fs::remove_file(&path);
        assert_eq!(discovered.len(), 1);
        match &discovered[0] {
            DiscoveredExtension::Loaded(inst) => {
                assert_eq!(inst.name(), "my-ext");
                assert_eq!(inst.config().key_count(), 1);
                assert_eq!(
                    inst.config().config_map.get("greeting"),
                    Some(&ConfigValue::String("hello".to_string())),
                );
            }
            _ => panic!("expected loaded"),
        }
    }

    #[test]
    fn provider_spec_missing_path_lands_as_failed() {
        let spec = SqlExtensionSpec {
            name: "gone".into(),
            path: PathBuf::from("/definitely/not/here/gone.wasm"),
            config: Default::default(),
        };
        let discovered = with_env(None, || {
            discover_sql_extensions(&probe_ctx(), &[spec])
        });
        assert_eq!(discovered.len(), 1);
        assert!(!discovered[0].is_loaded());
    }

    #[test]
    fn duplicate_path_prefers_provider_slot_over_env_slot() {
        // Config-provider slot AND env-var slot both point at the
        // same file. Config-provider entry wins because it carries
        // the config map; env-var entry is deduped out.
        let path = write_stub_wasm("wasmos-9c2b-disc-dupe.wasm");
        let path_str = path.to_string_lossy().into_owned();
        let mut config = std::collections::HashMap::new();
        config.insert(
            "winner".to_string(),
            ConfigValue::String("provider".to_string()),
        );
        let spec = SqlExtensionSpec {
            name: "dupe".into(),
            path: path.clone(),
            config,
        };
        let discovered = with_env(Some(&path_str), || {
            discover_sql_extensions(&probe_ctx(), &[spec])
        });
        let _ = std::fs::remove_file(&path);
        assert_eq!(discovered.len(), 1, "duplicate should be deduped");
        match &discovered[0] {
            DiscoveredExtension::Loaded(inst) => {
                assert_eq!(inst.config().key_count(), 1);
                assert_eq!(
                    inst.config().config_map.get("winner"),
                    Some(&ConfigValue::String("provider".to_string())),
                );
            }
            _ => panic!("expected loaded"),
        }
    }
}
