//! `wasmos-chronos` — durable scheduler for WasmOS, per ADR-0015.
//!
//! S0 of the rollout (crate scaffolding + WIT surface). See
//! `docs/adr/ADR-0015-chronos-scheduler.md` for the full design and
//! `docs/design/chronos.md` + `docs/design/chronos-addendum.md` for
//! the decisions that shaped it.
//!
//! # What Chronos schedules
//!
//! Time-based execution of WebAssembly component operations across
//! WasmOS environments: native, distributed cluster, edge, browser
//! (with remote delegation), embedded. The caller declares:
//!
//! - A **schedule** (`once`, `interval` fixed-rate/fixed-delay,
//!   `cron` with IANA timezone and DST policy).
//! - An **invocation target** (component / actor / service). S1 ships
//!   `service` only; S5 (partial) adds `actor` and `component`
//!   dispatch via the [`dispatcher::ActorTargetDispatcher`] +
//!   [`dispatcher::ComponentTargetDispatcher`] trait seams — absent
//!   an installed backend, the default null dispatchers return
//!   stable `chronos.actor / actor-runtime-unavailable` and
//!   `chronos.component / component-runtime-unavailable` errors
//!   (see `docs/design/chronos-actor-targets.md`).
//! - An **execution identity** — a delegated principal reference plus
//!   a list of grant UUIDs into `wasmos-capability-authority` plus an
//!   optional pinned WIT interface hash for argument validation.
//! - **Policies**: misfire, concurrency, retry (backoff + jitter),
//!   timeout, delivery guarantee (at-most-once / at-least-once),
//!   retention.
//! - A **placement policy**: required and preferred features and
//!   labels, locality preference, fallback (`wait` / `fail` /
//!   `delegate`).
//!
//! Chronos determines *where*, *which runtime*, *how coordinated*,
//! *how retried*, *how observed*.
//!
//! # Data model (six core types, seven policy sub-records)
//!
//! - `Job` + `JobRevision` — durable named definition; every
//!   material update creates a new revision so occurrences reference
//!   the exact revision that scheduled them.
//! - `Occurrence` — one logical scheduled firing. IDs are
//!   deterministic (`hash(job_id || revision || scheduled_at)`) so
//!   duplicate suppression survives restart and leader change.
//! - `Execution` — one processing attempt of an occurrence.
//! - `Attempt` — one invocation attempt within an execution.
//! - `Claim` — durable ownership assertion by a worker, fenced by a
//!   monotonic `lease-epoch`.
//!
//! Policy records: misfire, concurrency, retry, timeout, delivery,
//! failure, retention.
//!
//! # SQL procedure surface (`wasmos.chronos.*`)
//!
//! Ten procedures registered as a `ProcedureProvider` per ADR-0015
//! §Procedure surface: `create-job`, `update-job`, `get-job`,
//! `list-jobs`, `pause-job`, `resume-job`, `delete-job`,
//! `trigger-now`, `list-occurrences`, `cancel-execution`. Central
//! capabilities: `wasmos:chronos/admin` (mutations),
//! `wasmos:chronos/read` (reads), plus per-target
//! `wasmos:chronos/dispatch@target=...` for delegated execution.
//!
//! # WIT surface (`wasmos:chronos@0.1.0`)
//!
//! `wit/deps/wasmos-chronos/chronos.wit` exports the same semantics
//! for wasm-component clients. S3 of the rollout ships the downstream
//! world enabling a wasm-component variant of Chronos to swap in
//! behind the same SQL surface — this supersedes ADR-0013 Slice-S6.
//!
//! # Capability enforcement
//!
//! Chronos consumes `wasmos-capability-authority`'s
//! `Bootstrap::authority().check(...)` directly — no wait for the
//! SqlService S7 permissive-mode flip. Every dispatch attempt
//! re-checks all grants on the job. Revocation is pull-only in the
//! current authority (see ADR-0015 §Consequences); Chronos re-checks
//! at attempt boundaries. Chronos emits its own `wasmos:audit`
//! events for job lifecycle transitions until the authority closes
//! its audit-sink gap (ADR-0011 §Consequences).
//!
//! # Installation pattern
//!
//! Same cycle-free shape wasmos-scheduler and wasmos-capability-
//! authority use — this crate does NOT depend on `wasmos-runtime`.
//! Registration happens at the wasmos-runtime call site:
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_chronos::{ChronosService, SqliteStore};
//! use wasmos_sql_types::procedures::ProcedureProvider;
//!
//! let store = Arc::new(SqliteStore::open("chronos.db")?);
//! let service = Arc::new(ChronosService::new(store));
//! let provider: Arc<dyn ProcedureProvider> = wasmos_chronos::install(service);
//! sql_service.register_procedure_provider(provider);
//! ```
//!
//! `ChronosService`, `SqliteStore`, and `install` land in S1. The S0
//! crate compiles with no exported types.
//!
//! # Relationship to wasmos-scheduler
//!
//! `wasmos-scheduler` remains as a compat adapter — its
//! `wasmos.scheduler.*` procedures translate onto `wasmos.chronos.*`.
//! External principals holding `wasmos:scheduler/admin` grants
//! continue working; the adapter maps them to `wasmos:chronos/admin`
//! at the translation boundary. That translation lands in S4 of the
//! rollout. See ADR-0015 §Decision for the split and rationale.

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
// `unsafe_code` is `forbid` on native (the crate has zero unsafe on
// that target) and relaxed to `deny` on `wasm32-*` because
// `store_sqlite_wit::WitSqliteStore` asserts `Send + Sync` on the
// WIT-generated `Connection` resource — safe in a single-threaded
// wasm-guest world (see the module-level SAFETY note) but requires
// the `unsafe impl` marker syntax. `forbid` cannot be overridden per
// scope; `deny` can, and every allow is annotated at the impl site.
#![cfg_attr(not(target_arch = "wasm32"), forbid(unsafe_code))]
#![cfg_attr(target_arch = "wasm32", deny(unsafe_code))]
// Doc-comment prose uses WasmOS / Chronos / ADR-0015 as brand nouns
// rather than rustdoc-linkable items, and every public type will
// repeat the `Chronos` prefix by design (ChronosService,
// ChronosStore, ChronosProcedureProvider) — both false positives
// under clippy::pedantic.
#![allow(clippy::doc_markdown)]
#![allow(clippy::module_name_repetitions)]

pub mod calendar;
pub mod cancel;
pub mod core;
pub mod dispatcher;
pub mod driver;
pub mod install;
pub mod leader;
pub mod planner;
pub mod procedures;
pub mod projections;
pub mod retention;
pub mod store;
/// Native SQLite-backed [`store::ChronosStore`] implementation.
///
/// Available on all non-wasm targets; on `wasm32-*` the substrate
/// is [`store_sqlite_wit`] instead — see
/// `docs/design/chronos-wasm32-status.md` for why the native path
/// (`sqlite-component-core` → `libsqlite3-sys`) is not usable in a
/// wasm-guest world.
#[cfg(not(target_arch = "wasm32"))]
pub mod store_sqlite;
/// wasm32-only SQLite-backed [`store::ChronosStore`] implementation
/// consuming SQLite as a WIT-imported component interface
/// (`sqlink:wasm@0.1.0/high-level`). The wasm-guest binds against
/// SQLite's resource ABI instead of compiling C sources, sidestepping
/// the WASI sysroot requirement. See
/// `docs/design/chronos-wasm32-status.md`.
#[cfg(target_arch = "wasm32")]
pub mod store_sqlite_wit;
pub mod types;

pub use install::{
    install_all, install_all_late_dispatcher, ChronosHandles, InstallOptions,
};
pub use leader::{
    new_leader_view_slot, null_leader_view_slot, LeaderView, LeaderViewSlot, NullLeaderView,
};
