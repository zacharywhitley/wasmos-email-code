//! Per-procedure argument decode + dispatch.
//!
//! One entry point ([`dispatch`]) fans out to seven per-CALL
//! handlers. Each handler:
//!
//! 1. Decodes positional arguments from `&[Value]` into typed
//!    parameters. Rejects with [`ProcedureError::InvalidArgument`]
//!    on shape mismatch — arity and per-slot [`Value`] variant are
//!    both checked.
//! 2. For `idempotent`-class procedures with an
//!    [`InvocationContext::operation_id`], consults the
//!    [`IdempotencyCache`] first and returns the stored
//!    [`ProcedureResult`] on hit (per ADR-0010 §Notes — repeated
//!    `operation-id` returns the previously assigned handle rather
//!    than creating a new one).
//! 3. Runs against the registry / loader.
//! 4. Records the fresh result in the idempotency cache before
//!    returning, so a same-context retry short-circuits at (2).
//!
//! The [`IdempotencyCache`] is a fixed 16-slot ring — enough for
//! sequential control-plane retries without unbounded growth.
//! Older entries fall off silently; a caller whose retry window
//! exceeds 16 intervening calls re-executes the operation. Slice-B
//! bound is intentional; a persistent cache lives with the workflow
//! substrate (ADR-0010 Slice-E).

use std::collections::VecDeque;

use wasmos_sql_types::procedures::{
    InvocationContext, ProcedureError, ProcedureResult,
};
use wasmos_sql_types::Value;

use crate::provider::ComponentManager;

mod component;
mod helpers;
mod instance;
mod start;

use component::{handle_load, handle_unload};
use helpers::{component_row_json, instance_row_json, poisoned, value_to_uuid};
use instance::{handle_instantiate, handle_stop};
use start::handle_start;

// Test-only aliases: `procedures/tests.rs` uses `use super::*;`
// and reaches these names unqualified. Child modules see the
// parent's private `use` bindings, so plain (non-pub) `use` here
// is enough — no re-export needed.
#[cfg(test)]
use {
    component::emit_load_failure,
    helpers::{maybe_bump_denied, parse_requested_caps},
    uuid::Uuid,
    wasmtime::component::Component,
};

/// Fixed capacity of the [`IdempotencyCache`] ring buffer — small
/// on purpose so Slice B stays bounded without a durability story.
pub const IDEMPOTENCY_SLOTS: usize = 16;

/// Fixed-size LRU-ish memoisation of `(operation_id -> result)` for
/// `idempotent`-class procedures. Insertion evicts the oldest
/// entry once the ring is full; lookup is O(N) with N ≤
/// [`IDEMPOTENCY_SLOTS`], so cost is negligible.
#[derive(Debug, Default)]
pub struct IdempotencyCache {
    slots: VecDeque<(String, ProcedureResult)>,
}

impl IdempotencyCache {
    /// Return a clone of the cached result if `operation_id` is
    /// present.
    #[must_use]
    pub fn get(&self, operation_id: &str) -> Option<ProcedureResult> {
        self.slots
            .iter()
            .find(|(k, _)| k == operation_id)
            .map(|(_, v)| v.clone())
    }

    /// Insert `(operation_id, result)`. Evicts the oldest entry if
    /// the ring is full. Does nothing if `operation_id` already
    /// exists (first-write-wins matches "return the previously
    /// assigned handle").
    pub fn put(&mut self, operation_id: String, result: ProcedureResult) {
        if self.slots.iter().any(|(k, _)| k == &operation_id) {
            return;
        }
        if self.slots.len() >= IDEMPOTENCY_SLOTS {
            self.slots.pop_front();
        }
        self.slots.push_back((operation_id, result));
    }

    /// Number of cached entries. Test-facing.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// True when the cache holds no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// Route a CALL to its per-procedure handler. Called from
/// [`ComponentManager::invoke`].
///
/// # Errors
///
/// See individual handlers; propagated verbatim.
pub fn dispatch<S: Send + 'static>(
    cm: &ComponentManager<S>,
    procedure: &str,
    arguments: &[Value],
    context: &InvocationContext,
) -> Result<ProcedureResult, ProcedureError> {
    match procedure {
        "list" => handle_list(cm),
        "load" => handle_load(cm, arguments, context),
        "unload" => handle_unload(cm, arguments, context),
        "instantiate" => handle_instantiate(cm, arguments, context),
        "instances" => handle_instances(cm, arguments),
        "stop" => handle_stop(cm, arguments, context),
        "start" => handle_start(cm, arguments, context),
        _ => {
            // Return the payload-free NotFound the trait defines.
            // The dispatcher above (SqlService::execute_call) already
            // wraps this in a `SqlError::NotFound` carrying the FQN
            // `wasmos.components.<procedure>`, so the audit record
            // preserves the specific name without a redundant log
            // dep here.
            Err(ProcedureError::NotFound)
        }
    }
}

// ---------------------------------------------------------------------
// list — table of ComponentRecord rows, one JSON per row.
// ---------------------------------------------------------------------

fn handle_list<S: Send + 'static>(cm: &ComponentManager<S>) -> Result<ProcedureResult, ProcedureError> {
    let state = cm.state.lock().map_err(poisoned)?;
    let rows: Vec<Value> = state
        .registry
        .components()
        .map(|c| Value::Json(component_row_json(c)))
        .collect();
    Ok(ProcedureResult::Rows(rows))
}


// ---------------------------------------------------------------------
// instances — filtered table read.
// ---------------------------------------------------------------------

fn handle_instances<S: Send + 'static>(
    cm: &ComponentManager<S>,
    args: &[Value],
) -> Result<ProcedureResult, ProcedureError> {
    // Zero args → no filter; one arg → filter by component_id
    // (matches the `component_id?` optional parameter shape).
    let filter = match args {
        [] => None,
        [Value::Null] => None,
        [only] => Some(value_to_uuid(only, "component_id")?),
        _ => {
            return Err(ProcedureError::InvalidArgument(format!(
                "instances(): expected 0 or 1 argument, got {}",
                args.len()
            )));
        }
    };
    let state = cm.state.lock().map_err(poisoned)?;
    let rows: Vec<Value> = state
        .registry
        .instances(filter)
        .map(|i| {
            // Task-20 — touch every instance the operator's `instances(...)`
            // read exposes. Thin idle signal ("operator is watching this
            // instance → not idle") but nonzero; the real hot-path touch
            // sites arrive with the invoke procedure in ADR-0010 Slice-D.
            // Cheap: an atomic store under `Ordering::Relaxed` per row.
            i.touch();
            Value::Json(instance_row_json(i))
        })
        .collect();
    Ok(ProcedureResult::Rows(rows))
}


// ---------------------------------------------------------------------
// start — workflow-class handler now lives in `start.rs`; see
// [`start::handle_start`] for the pipeline.
// ---------------------------------------------------------------------

// (Slice-B `wall_clock_ns` helper was removed with Slice C —
// `Registry::register_instance` now stamps `started_at_ns` itself,
// so the procedures module no longer needs a local clock helper.)

#[cfg(test)]
mod tests;
