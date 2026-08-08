//! `wasmos-scheduler` — Slices S1 → S3 of ADR-0013.
//!
//! Slice S3 adds KV-backed persistence ([`kv_store::KvStore`],
//! wrapping the same `wasm-continuity-kv-backend` substrate
//! `wasmos:host/kv` uses) and real cron parsing
//! ([`cron_parse::parse_cron`]). Every state-mutating procedure
//! from S1 + every firing recorded by the S2 engine now survives
//! host restart when the crate is opened over a live KV backend.
//! `InMemoryStore` is retained for tests + boots that lack a KV
//! provider (ADR-0013 §Persistence "boot-log warning + graceful
//! fallback" path).
//!
//! Publishes eight administrative procedures under the
//! `wasmos.scheduler` schema as a native Rust [`ProcedureProvider`]:
//!
//! | Procedure | Class | Required capability | Slice-S1 shape |
//! |---|---|---|---|
//! | `wasmos.scheduler.schedule(name, target, arguments, trigger, idempotency_key?)` | `idempotent` | `wasmos:scheduler/admin` | real — persists a `Job` in the store |
//! | `wasmos.scheduler.cancel(job_id)` | `atomic` | `wasmos:scheduler/admin` | real — transitions state → `Cancelled` |
//! | `wasmos.scheduler.pause(job_id)` | `atomic` | `wasmos:scheduler/admin` | real — transitions state → `Paused` |
//! | `wasmos.scheduler.resume(job_id)` | `atomic` | `wasmos:scheduler/admin` | real — transitions state → `Scheduled` |
//! | `wasmos.scheduler.trigger-now(job_id)` | `workflow` | `wasmos:scheduler/admin` | **stub** — returns `sched:{uuid}` workflow-id but does not fire |
//! | `wasmos.scheduler.list(filter?)` | `idempotent` | `wasmos:scheduler/read` | real — enumerates the in-memory store |
//! | `wasmos.scheduler.describe(job_id)` | `idempotent` | `wasmos:scheduler/read` | real — job row + empty firings history |
//! | `wasmos.scheduler.purge-history(job_id, older_than)` | `atomic` | `wasmos:scheduler/admin` | real — always returns 0 (firings land S2) |
//!
//! # Slice S1 boundary
//!
//! - `schedule` / `cancel` / `pause` / `resume` / `list` / `describe`
//!   / `purge-history` fully mutate or read the in-memory store.
//! - `trigger-now` is deliberately a **stub**: it returns a synthetic
//!   `workflow-id` in the ADR-0013 §Workflow-id-semantics form
//!   `sched:{firing-uuid}` but does not spawn a downstream CALL. The
//!   async firing engine + re-entrant [`ProcedureDispatcher`] path
//!   lands in Slice S2, where the `mpsc + oneshot` bridge from
//!   ADR-0013 §Sync-invoke → async-tokio bridging becomes real.
//! - No timers (`tokio::time::sleep_until`), no re-entrant dispatch,
//!   no persistence. The [`SchedulerEngine`] is a store handle
//!   placeholder; Slice S2 grows it into the driver task.
//!
//! # Capability grammar
//!
//! Per ADR-0012 all `required_capability` strings follow
//! `<ns>:<subsystem>/<action>[@<version>]`. This crate ships:
//!
//! - `wasmos:scheduler/admin` — every mutating CALL
//!   (`schedule`, `cancel`, `pause`, `resume`, `trigger-now`,
//!   `purge-history`).
//! - `wasmos:scheduler/read` — the two read CALLs (`list`,
//!   `describe`), matching the read/write split ADR-0012 §How the
//!   three companion ADRs use this called out for the scheduler.
//!
//! # Installation pattern
//!
//! The crate deliberately does **not** depend on `wasmos-runtime`
//! (owner of `SqlService`) to preserve the future
//! `wasmos-runtime` → `wasmos-scheduler` arrow boot wiring will
//! close without a workspace cycle. Register the scheduler at the
//! `wasmos-runtime` call site or in test harnesses:
//!
//! ```ignore
//! use std::sync::Arc;
//! use wasmos_scheduler::{SchedulerEngine, InMemoryStore};
//! use wasmos_sql_types::procedures::ProcedureProvider;
//!
//! let store = Arc::new(InMemoryStore::default());
//! let engine = Arc::new(SchedulerEngine::new(store));
//! let provider: Arc<dyn ProcedureProvider> = wasmos_scheduler::install(engine);
//! sql_service.register_procedure_provider(provider);
//! ```
//!
//! # Central capability enforcement
//!
//! The `required_capability` strings are shipped so a future
//! capability authority can bind grants against a stable set of
//! names, but the central check in `SqlService::execute_call` is
//! still permissive as of Slice 11 — any principal can invoke any
//! `wasmos.scheduler.*` procedure. Enforcement lands with the
//! capability-authority service (the second of the three named
//! `ProcedureProvider` consumers in ADR-0013's roadmap; the
//! authority's own S7 enforcement flip owns the transition).

#![warn(missing_docs)]
#![warn(clippy::pedantic)]
#![forbid(unsafe_code)]
// Same allow list as `wasmos-component-manager`: our doc prose uses
// WasmOS / WasmCM / UUIDv7 as brand nouns rather than
// rustdoc-linkable items, and the crate name repeats in every
// public struct name (`SchedulerEngine`, `SchedulerStore`,
// `SchedulerProcedureProvider`) by design — both false positives
// under `clippy::pedantic`.
#![allow(clippy::doc_markdown)]
#![allow(clippy::module_name_repetitions)]

pub mod cron_parse;
pub mod engine;
pub mod jobs;
pub mod kv_store;
pub mod procedures;
pub mod provider;
pub mod store;
pub mod workflow_provider;

pub use workflow_provider::{SchedulerWorkflowProvider, SCHED_WORKFLOW_PREFIX};

use std::sync::Arc;
use wasmos_sql_types::procedures::ProcedureProvider;

pub use engine::{Clock, EngineError, SchedulerEngine, SystemClock};
pub use jobs::{Firing, Job, JobState, Trigger};
pub use kv_store::KvStore;
pub use provider::{Config, SchedulerProcedureProvider};
pub use store::{InMemoryStore, SchedulerStore, StoreError};

/// Upcast a [`SchedulerEngine`] into an `Arc<dyn ProcedureProvider>`
/// so the caller can hand it to `SqlService::register_procedure_provider`
/// without naming the trait object type at the call site.
///
/// This is the "install fn" ADR-0013 §Wiring-into-ADR-0006-phases
/// step 5 references: the SqlService-typed convenience wrapper cannot
/// live here without creating a workspace cycle with
/// `wasmos-runtime`, so the shipped shape is a cycle-free upcast —
/// the caller performs the actual `register_procedure_provider`
/// call.
#[must_use]
pub fn install(engine: Arc<SchedulerEngine>) -> Arc<dyn ProcedureProvider> {
    Arc::new(SchedulerProcedureProvider::new(engine, Config::default()))
}
