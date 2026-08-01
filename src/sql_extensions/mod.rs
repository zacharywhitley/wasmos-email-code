//! Slice 9c-2a — scaffolding for WASM-authored DuckDB extensions.
//!
//! Sits between the SqlService's owned `duckdb::Connection` and
//! `ducklink-runtime`'s wasm-component loader. Stage 9c-2a lands
//! the scaffolding only — the types, the `ExtensionServices` sink,
//! boot-time discovery — with NO wasm actually loaded into wasmtime
//! and NO DuckDB registration wired yet. Stage 9c-2b turns the sink's
//! defaults into a real config/logging path; Stage 9c-2c ships a demo
//! `.wasm` scalar extension (`reverse(VARCHAR) -> VARCHAR`) and the
//! `duckdb::Connection::create_scalar_function` binding that proves
//! `SELECT reverse('hello')` round-trips through wasm.
//!
//! ## Module layout
//!
//! - [`services`] — `SqlHostServices`, the wasmos-side impl of
//!   `ducklink_runtime::extension::ExtensionServices`. Every method
//!   returns a sensible default (no wasm has called back into it yet).
//! - [`instance`] — [`ExtensionInstance`], a placeholder record for
//!   one discovered extension. Stage 9c-2b grows this to hold a
//!   `Mutex<wasmtime::Store<SqlHostServices>>` + the ducklink
//!   `ExtensionInstance` returned by `load_component`.
//!
//! ## Boot integration
//!
//! `bootstrap::init()` walks `WASMOS_SQL_EXTENSIONS_PATH` (colon-
//! separated `.wasm` paths) via [`discover::discover_sql_extensions`],
//! constructs an [`ExtensionInstance`] for each entry, and hands the
//! list to `SqlService::with_extensions()`. Recovery-mode boot passes
//! an empty extension set deliberately — extensions are capability-
//! adjacent and MUST NOT run on a Failed system (see `bootstrap.rs`
//! `recovery_system()`).

pub mod discover;
pub mod instance;
pub mod services;

pub use discover::{discover_sql_extensions, DiscoveredExtension, EXTENSIONS_ENV_VAR};
pub use instance::{ExtensionConfig, ExtensionInstance};
pub use services::SqlHostServices;

/// Failure taxonomy for extension discovery + installation. Distinct
/// from `SqlError` because extension failures are recoverable at boot
/// (log + skip) rather than aborting service graph construction.
#[derive(Debug)]
pub enum ExtensionError {
    /// Path in `WASMOS_SQL_EXTENSIONS_PATH` doesn't exist or isn't
    /// readable. Skipped by the discovery walk with a boot-log entry.
    NotFound(String),
    /// File exists but couldn't be loaded as a wasm component. Stage
    /// 9c-2a only records file metadata; Stage 9c-2b starts producing
    /// real load-failure diagnostics.
    LoadFailed(String),
    /// The extension loaded but installation into DuckDB (scalar-fn
    /// registration) failed. Stage 9c-2a never emits this; wired in
    /// Stage 9c-2c.
    InstallFailed(String),
}

impl std::fmt::Display for ExtensionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(s) => write!(f, "extension not found: {s}"),
            Self::LoadFailed(s) => write!(f, "extension load failed: {s}"),
            Self::InstallFailed(s) => write!(f, "extension install failed: {s}"),
        }
    }
}

impl std::error::Error for ExtensionError {}
