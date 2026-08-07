//! Slice 9c-2a/b — scaffolding for WASM-authored DuckDB extensions.
//!
//! Sits between the SqlService's owned `duckdb::Connection` and
//! `ducklink-runtime`'s wasm-component loader. Stage 9c-2a landed the
//! scaffolding (types + boot-time discovery + install-once hook, no
//! wasm loaded, no DuckDB registration); Stage 9c-2b (this stage)
//! turns [`ExtensionConfig`] into a typed record and wires the
//! [`SqlHostServices`] getters through a real string↔string config
//! map fed by the configuration-provider's `sql_extensions[]` slot.
//! Stage 9c-2c ships a demo `.wasm` scalar extension and the
//! `duckdb::Connection::create_scalar_function` binding that proves
//! `SELECT reverse('hello')` round-trips through wasm.
//!
//! ## Module layout
//!
//! - [`config`] — [`config::SqlExtensionSpec`] (the record the
//!   configuration-provider returns per extension) + the JSON parser
//!   that extracts `sql_extensions[]` out of a
//!   [`SystemConfiguration.body`](crate::configuration::SystemConfiguration).
//! - [`discover`] — the two-slot boot-time discovery walk
//!   (configuration-provider first, env-var override second).
//! - [`instance`] — [`ExtensionInstance`], a discovered extension
//!   record carrying the typed [`ExtensionConfig`]. Stage 9c-2c grows
//!   this to hold a `Mutex<wasmtime::Store<SqlHostServices>>` + the
//!   ducklink `ExtensionInstance` returned by `load_component`.
//! - [`services`] — [`SqlHostServices`], the wasmos-side impl of
//!   `ducklink_runtime::extension::ExtensionServices`. Stage 9c-2b
//!   real getters + list_keys land here.
//!
//! ## Boot integration
//!
//! `bootstrap::init()` runs the two-slot discovery walk between phase
//! 4 (config-provider discovery) and phase 8 (boot-record publish).
//! The configuration-provider's JSON body is parsed for a
//! `sql_extensions[]` array via
//! [`config::parse_sql_extensions_from_body`]; each entry lands as
//! an [`ExtensionInstance`] with the config map threaded through.
//! Env-var-discovered paths land additively with an empty config
//! map. Recovery-mode boot passes an empty spec set deliberately —
//! extensions are capability-adjacent and MUST NOT run on a Failed
//! system (see `bootstrap.rs` `recovery_system()`).

pub mod config;
pub mod discover;
pub mod instance;
pub mod services;

pub use config::{parse_sql_extensions_from_body, ConfigValue, SqlExtensionSpec};
pub use discover::{discover_sql_extensions, DiscoveredExtension, EXTENSIONS_ENV_VAR};
pub use instance::{ExtensionConfig, ExtensionInstance};
pub use services::SqlHostServices;

/// Re-export ducklink's `ExtensionServices` trait + adjacent error /
/// log types so downstream integration tests + embedders can invoke
/// the sink's methods (which are trait methods on
/// [`SqlHostServices`]) without a direct `ducklink-runtime`
/// dependency. Same shape the crate has for `wasmtime` types elsewhere.
pub use ducklink_runtime::extension::{
    ConfigError, ExtensionServices, LogField, LogLevel,
};

/// Failure taxonomy for extension discovery + installation. Distinct
/// from `SqlError` because extension failures are recoverable at boot
/// (log + skip) rather than aborting service graph construction.
#[derive(Debug)]
pub enum ExtensionError {
    /// Path in `WASMOS_SQL_EXTENSIONS_PATH` doesn't exist or isn't
    /// readable. Skipped by the discovery walk with a boot-log entry.
    NotFound(String),
    /// File exists but couldn't be loaded as a wasm component. Stage
    /// 9c-2a/b only record file metadata; Stage 9c-2c starts
    /// producing real load-failure diagnostics.
    LoadFailed(String),
    /// The extension loaded but installation into DuckDB (scalar-fn
    /// registration) failed. Stage 9c-2a/b never emit this; wired in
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
