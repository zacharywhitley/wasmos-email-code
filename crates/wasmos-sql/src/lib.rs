//! `wasmos-sql` — the [`SqlService`] CALL/SELECT engine, extracted
//! from `wasmos-runtime` per ADR-0029 Phase 4.3.a.
//!
//! ## Why this crate exists
//!
//! Pre-extraction, every consumer that wanted `SqlService` (Chronos
//! integration tests, scheduler CALL tests, capability-authority
//! projection tests, downstream provider crates) pulled the whole
//! `wasmos-runtime` root crate — which transitively pulled wasmtime.
//! That coupling was Phase 4.2's biggest single lever for draining
//! `MIGRATION_EXCEPTIONS`. Pulling this file surface out into its own
//! crate breaks the chain: `wasmos-sql` has zero wasmtime dep of its
//! own, and consumers switching from `wasmos-runtime = …` to
//! `wasmos-sql = …` drain from the exceptions list on the spot.
//!
//! ## The trait bridge — `SqlExtensionLifecycle`
//!
//! `SqlService.extensions` used to hold `Vec<Arc<ExtensionInstance>>`,
//! where `ExtensionInstance` internally owns `Mutex<wasmtime::Store>`
//! for wasm-authored DuckDB extensions (ADR-0011 Slice 9c-2c). To
//! keep this crate wasmtime-free, that field is now
//! `Vec<Arc<dyn SqlExtensionLifecycle>>` — the concrete
//! `wasmos_runtime::sql_extensions::ExtensionInstance` implements the
//! trait but never appears in this crate. Consumers who register
//! extensions today (`svc.register_extension(instance)`) continue to
//! work via the standard `Arc<T> → Arc<dyn Trait>` coercion.
//!
//! Trait surface is deliberately minimal (three cheap accessors)
//! because that's every method SqlService actually calls today. The
//! Slice 9c-2c DuckDB scalar-fn install hook lives in
//! `wasmos-runtime`'s own concrete `ExtensionInstance` — this crate
//! only needs to iterate + log at boot time.
//!
//! ## Backward-compatibility
//!
//! `wasmos-runtime` publishes a re-export shim
//! (`pub use wasmos_sql::*` under `wasmos_runtime::sql`) so every
//! existing `wasmos_runtime::sql::SqlService` import in the workspace
//! keeps compiling untouched. Consumers migrate to
//! `wasmos_sql::SqlService` on their own schedule — the shim never
//! rots.

#![warn(missing_docs)]
#![warn(rust_2018_idioms)]

mod duckdb_adapter;
mod helpers;
mod parser;
mod service;
mod shape;
mod sqlite_adapter;
#[cfg(test)]
mod tests;
mod types;

pub use service::SqlService;
pub use types::{engine_for_schema, Engine, QueryResult, SqlError};
// Re-export the parser's public surface — bootstrap + tests reach it
// via the historical `wasmos_runtime::sql::{is_call_statement,
// parse_call, parse_call_args}` path; the shim re-exports these too.
pub use parser::{is_call_statement, parse_call, parse_call_args};

/// Portable trait bridging [`SqlService`] to the runtime crate's
/// concrete `ExtensionInstance` without pulling `wasmtime` or
/// `ducklink-runtime` into this crate. Callers construct a concrete
/// `ExtensionInstance` (which owns a `Mutex<wasmtime::Store>` for
/// wasm-authored DuckDB extensions) and pass an `Arc<ExtensionInstance>`
/// to [`SqlService::register_extension`]; the standard
/// `Arc<T> → Arc<dyn Trait>` coercion satisfies this trait bound
/// without any per-call-site touch-up.
///
/// The three methods below are every accessor `SqlService` actually
/// uses today — boot-time logging of registered extensions. When
/// Slice 9c-2c wires real DuckDB scalar-function registration through
/// the extension host, that method will land as a fourth trait method
/// (`install_into_duckdb(&duckdb::Connection) -> Result<(),
/// SqlExtensionError>`); adding it doesn't break existing impls
/// because the concrete `ExtensionInstance` already knows how.
pub trait SqlExtensionLifecycle: Send + Sync + 'static {
    /// Human-readable identifier for boot-log messages + the
    /// eventual `wasmos.system.sql_extensions` projection.
    fn name(&self) -> &str;

    /// Filesystem path the extension component was loaded from.
    /// Used verbatim in boot-log lines that consumers grep for
    /// during deployment triage.
    fn path(&self) -> &std::path::Path;

    /// Component size in bytes as observed at discovery time. Used
    /// in the same boot-log line as [`Self::name`] and
    /// [`Self::path`] so operators can spot a corrupted or truncated
    /// extension before it tries to load.
    fn size_bytes(&self) -> u64;
}
