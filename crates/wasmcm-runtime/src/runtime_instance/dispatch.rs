//! Dispatch surface of [`RuntimeInstance`] — call_export and friends.
//!
//! Mechanically split out of `runtime_instance/mod.rs` per
//! `docs/reviews/2026-08-15-structural-review.md` recommendation #4.
//! No logic changes from the pre-split shape.
//!
//! Owns:
//! - `call_scalar_export` — M3 scalar-only shim over `call_export`
//! - `call_export` — general M4 entry point (auto post-return)
//! - `call_export_no_auto_post_return` — manual post-return mode
//! - `consume_result_and_post_return` — companion to the manual mode
//! - `call_export_core` — the sync dispatch body
//! - `call_export_async_core` — the async callback-driven dispatch body
//! - `delegate_binding_for` / `project_instance_export` — delegate
//!   projection helpers shared between the two dispatch bodies

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::{
    flat_or_memory_params, flat_or_memory_results, ComponentValue, CoreValue, ParamMode,
};
use wasmcm_host_api::{FuncHandle, HostEngine, Value};
use wasmcm_ir::{Component, FuncType};

use crate::{
    marshal, marshal_align, marshal_size, params_tuple_layout, plan, waitable_event,
    CallExportCoreOutcome, DelegateBinding, ExportBindingKind, GeneratedAdapter, ParamSlot,
    PendingPostReturn, PreemptClass, ResolvedCanonOpts, ResultSlot, RuntimeError,
};

use super::{AsyncTaskGuard, RuntimeInstance};

/// Wall 28h phase-bracket op codes emitted via `HostEngine::diag_probe`.
/// Mirrors `wasmcm_runtime_guest::diag::op::{MARSHAL_LOWER_ENTER, ...}`
/// (the guest owns the trace-ring taxonomy; the runtime crate is
/// host-agnostic and cannot depend on the guest, so the numeric values
/// are duplicated here — keep in sync).
mod diag_op {
    pub const MARSHAL_LOWER_ENTER: u32 = 110;
    pub const MARSHAL_LOWER_EXIT: u32 = 111;
    pub const ENGINE_CALL_ENTER: u32 = 112;
    pub const ENGINE_CALL_EXIT: u32 = 113;
    pub const MARSHAL_LIFT_ENTER: u32 = 114;
    pub const MARSHAL_LIFT_EXIT: u32 = 115;
    pub const POST_RETURN_ENTER: u32 = 116;
    pub const POST_RETURN_EXIT: u32 = 117;
}

impl RuntimeInstance {
    /// Call a scalar-signatured component-model export by name.
    ///
    /// Kept as a shim over [`Self::call_export`] so M3 callers do not
    /// have to change. Rejects non-scalar signatures up front with an
    /// [`RuntimeError::Unsupported`] naming the offending arm — this
    /// preserves the M3 diagnostic surface for callers that
    /// specifically wanted "scalar-only or nothing".
    ///
    /// # Errors
    ///
    /// See [`Self::call_export`].
    pub fn call_scalar_export(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        // Look up the binding once so we can surface the scalar-only
        // diagnostic without going through the general marshaller.
        let binding = self
            .exports
            .get(name)
            .ok_or_else(|| RuntimeError::MissingExport(name.into()))?;
        // Only the `Local` flavour caches a `signature` for the M3
        // scalar-only diagnostic; a `Delegate` binding forwards to a
        // nested instance whose own `call_scalar_export` (if any) is
        // what enforces the shape check.
        match &binding.kind {
            ExportBindingKind::Local(local) => {
                for slot in &local.signature.params {
                    if let ParamSlot::NonScalar { kind } = slot {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "export '{name}' has a non-scalar param ({kind}); \
                             scalar-only path used"
                        )));
                    }
                }
                if let ResultSlot::NonScalar { kind } = &local.signature.result {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}' has a non-scalar result ({kind}); \
                         scalar-only path used"
                    )));
                }
            }
            ExportBindingKind::Delegate(_)
            | ExportBindingKind::Instance(_)
            | ExportBindingKind::ImportedFunc(_) => {
                // Delegate, Instance-typed, and ImportedFunc bindings
                // surface as Unsupported from `call_export_core` on the
                // scalar-only path; the shim just forwards.
            }
        }
        self.call_export(engine, name, args)
    }

    /// Call a component-model export by name.
    ///
    /// General M4 entry point. Handles every value type in the M4
    /// scope: scalars, string, list, record, tuple, flags, enum.
    /// Aggregate variants outside the scope (variant / option /
    /// result / resources) surface as [`RuntimeError::Unsupported`].
    ///
    /// # Flow
    ///
    /// 1. Look up the cached internal export binding.
    /// 2. Verify param count matches the func's declared arity.
    /// 3. Compute the func's flat-param sequence; decide flat vs
    ///    memory mode via [`flat_or_memory_params`].
    /// 4. Lower each arg — recursing into aggregate arms and
    ///    stashing string / list payloads into guest memory via the
    ///    canon-opt `realloc`.
    /// 5. Call the core func through [`HostEngine::call`].
    /// 6. Decide flat vs memory mode for results; lift each result
    ///    accordingly.
    /// 7. If a `post-return` opt was declared, invoke it inline.
    ///    Manual-mode callers who want to observe post-return
    ///    ordering separately can use
    ///    [`Self::call_export_no_auto_post_return`] +
    ///    [`Self::consume_result_and_post_return`].
    ///
    /// # Errors
    ///
    /// [`RuntimeError::MissingExport`] on unknown export;
    /// [`RuntimeError::Unsupported`] for out-of-M4 types /
    /// arity mismatches; [`RuntimeError::Canonical`] on marshalling
    /// failures; [`RuntimeError::Engine`] on adapter failures;
    /// [`RuntimeError::PostReturnDebtViolation`] if a prior
    /// [`Self::call_export_no_auto_post_return`] left debt outstanding
    /// (the manual mode's post-return must fire before another call
    /// begins).
    pub fn call_export(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        // ADR-015 INV-1 (Gap A + Gap C): register this instance as
        // "currently entered" on the runtime-scoped MAY_ENTER guard
        // for the whole duration of the call, including any nested
        // delegate re-routing. A HostCallback fired from inside the
        // guest that tries to re-enter this instance sees the owner
        // in the set and gets `ReentryIntoInstance{ SameInstance }`;
        // an outer→nested→callback-into-outer sequence sees the outer
        // owner already there and gets `CrossInstanceNesting`.
        //
        // D-009 (elena-wasm): a `cancel-*` prefixed export is
        // classified as [`PreemptClass::Preempt`] and bypasses the
        // guard even when this owner is already active, so a
        // `cancel-command` reentry can reach the still-executing
        // outer `command()`'s instance. The bypass is recorded on
        // the guard's audit counter (surfaced by
        // [`Self::preempt_bypass_count`]).
        //
        // The RAII ticket releases on scope exit so `?` propagation
        // still tears down. See `crate::reentrancy` for the guard
        // contract and audit §6 Gap A/C for the rules cited.
        let _entry_ticket = self.reentrancy.try_enter(
            self.owner,
            "call_export",
            PreemptClass::for_export_name(name),
        )?;
        // M7 composition: a Delegate binding re-exports a nested-
        // component instance's canon-lift. Drive the call through the
        // nested instance's own `call_export` (which owns the correct
        // `Component`, resource tables, and canon opts for the
        // underlying lift), then propagate any post-return the nested
        // fired so the outer's counter reflects the aggregate
        // observable behaviour.
        //
        // PERF (2026-09-02): only components with nested instances
        // can have Delegate bindings (they exist to forward into
        // those). Skip the HashMap.get(name) lookup entirely for
        // plain (non-composed) components — the common case, e.g.
        // vtk-session. Saves one 50-60 char HashMap probe per invoke.
        if !self.nested_instances.is_empty() {
            if let Some(delegate) = self.delegate_binding_for(name) {
                let DelegateBinding {
                    nested_idx,
                    export_name,
                } = delegate;
                let nested = self.nested_instances.get_mut(nested_idx).ok_or_else(|| {
                    RuntimeError::Unsupported(alloc::format!(
                        "export '{name}' delegates to nested instance #{nested_idx} which no \
                     longer exists (composition wiring corruption)"
                    ))
                })?;
                let prev = nested.post_return_invocation_count;
                let results = nested.call_export(engine, &export_name, args)?;
                let delta = nested.post_return_invocation_count.saturating_sub(prev);
                self.post_return_invocation_count =
                    self.post_return_invocation_count.saturating_add(delta);
                return Ok(results);
            }
        }
        // Wall 10c: per-func projection out of an instance-typed
        // export. When the requested name isn't itself an export slot
        // (i.e. `call_export_core` would return `MissingExport`), see
        // whether it factors as `<iface_name><sep><inner_name>` where
        // `<iface_name>` names an instance-typed binding and
        // `<inner_name>` names an export on the projected nested
        // instance. The wit-bindgen 0.36 convention emits `#` as the
        // interface/func separator inside core-module export names
        // (`wasi:clocks/monotonic-clock@0.2.3#now`); the wit-parser CLI
        // + the wasm-cm inspector prefer `.`. Both are accepted here.
        //
        // PERF (2026-09-02): try call_export_core FIRST, catch its
        // MissingExport as the projection trigger. Previously we did
        // `if !self.exports.contains_key(name)` before the projection
        // check — a full HashMap lookup on the 50-60 char export name
        // per call on the hot path (session.invoke chains). Now the
        // common path pays exactly one HashMap lookup (inside
        // call_export_core), and the rare projection path pays two
        // (miss inside core + scan inside project_instance_export)
        // instead of contains_key + scan.
        let core_result = self.call_export_core(engine, name, args);
        let (out, post_return_ctx) = match core_result {
            Ok(pair) => pair,
            Err(RuntimeError::MissingExport(_)) => {
                if let Some((nested_idx, inner)) = self.project_instance_export(name) {
                    let nested = self.nested_instances.get_mut(nested_idx).ok_or_else(|| {
                        RuntimeError::Unsupported(alloc::format!(
                            "export '{name}' projects nested instance #{nested_idx} which no \
                             longer exists (composition wiring corruption)"
                        ))
                    })?;
                    let prev = nested.post_return_invocation_count;
                    let results = nested.call_export(engine, &inner, args)?;
                    let delta = nested.post_return_invocation_count.saturating_sub(prev);
                    self.post_return_invocation_count =
                        self.post_return_invocation_count.saturating_add(delta);
                    return Ok(results);
                }
                return Err(RuntimeError::MissingExport(name.into()));
            }
            Err(e) => return Err(e),
        };
        // Automatic mode: fire post-return inline, do NOT stash debt.
        if let Some((post_return_func, host_results)) = post_return_ctx {
            engine.diag_probe(diag_op::POST_RETURN_ENTER, host_results.len() as u64, 0);
            engine.call(post_return_func, &host_results)?;
            engine.diag_probe(diag_op::POST_RETURN_EXIT, 0, 0);
            self.post_return_invocation_count = self.post_return_invocation_count.saturating_add(1);
        }
        Ok(out)
    }

    /// Manual-mode counterpart to [`Self::call_export`].
    ///
    /// Behaves identically through the lower / call / lift phases —
    /// including populating the returned `Vec<ComponentValue>` — but
    /// does NOT invoke the canon lift's `(post-return)` opt. Instead,
    /// if the lift declares one, the runtime stashes a
    /// [`PendingPostReturn`] on the instance and returns; the caller
    /// MUST subsequently drive
    /// [`Self::consume_result_and_post_return`] before beginning any
    /// other export call.
    ///
    /// This is the entry point for callers that need to observe the
    /// exact ordering of "guest returns → host consumes → post-return
    /// fires" (differential-harness pins, coroutine-shaped hosts,
    /// tests of the debt-tracker itself). When the lift has no
    /// `(post-return)` opt, this behaves exactly like
    /// [`Self::call_export`] and leaves no debt.
    ///
    /// # Errors
    ///
    /// Same as [`Self::call_export`], plus
    /// [`RuntimeError::PostReturnDebtViolation`] if a prior manual-mode
    /// call has not yet been discharged.
    pub fn call_export_no_auto_post_return(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<Vec<ComponentValue>, RuntimeError> {
        // ADR-015 INV-1: same MAY_ENTER guard as the auto-post-return
        // path — see [`Self::call_export`] for the rationale.
        // D-009: `cancel-*` exports bypass the guard (mirrored here so
        // the manual-mode entry point stays behaviour-parity with the
        // automatic one).
        let _entry_ticket = self.reentrancy.try_enter(
            self.owner,
            "call_export_no_auto_post_return",
            PreemptClass::for_export_name(name),
        )?;
        // A Delegate binding's post-return lives on the nested
        // instance; the outer cannot honour a debt against a func it
        // doesn't own. The nested's own manual-mode entry point is
        // available for callers who need it — surface that fact with
        // a clean diagnostic.
        if self.delegate_binding_for(name).is_some() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "export '{name}' delegates to a nested-component instance (M7 composition); \
                 manual-mode post-return debt must be discharged on the nested instance \
                 directly — call the nested's `call_export_no_auto_post_return` if you need \
                 that ordering"
            )));
        }
        let (out, post_return_ctx) = self.call_export_core(engine, name, args)?;
        if let Some((post_return_func, host_results)) = post_return_ctx {
            // Stash the debt; the caller must clear it via
            // `consume_result_and_post_return` before the next call.
            self.post_return_debt = Some(PendingPostReturn {
                export_name: name.into(),
                post_return_func,
                flat_result_values: host_results,
            });
        }
        Ok(out)
    }

    /// Look up an export by name and return its [`DelegateBinding`]
    /// (cloned so the borrow is released) if it is a delegate, else
    /// `None`. Callers can then split the `&mut self` borrow across
    /// [`Self::nested_instances`] without contention.
    pub(crate) fn delegate_binding_for(&self, name: &str) -> Option<DelegateBinding> {
        match &self.exports.get(name)?.kind {
            ExportBindingKind::Delegate(d) => Some(d.clone()),
            ExportBindingKind::Local(_)
            | ExportBindingKind::Instance(_)
            | ExportBindingKind::ImportedFunc(_) => None,
        }
    }

    /// Wall 10c: try to factor `name` as `<iface><sep><inner>` where
    /// `iface` names an instance-typed export ([`ExportBindingKind::Instance`])
    /// and `inner` is a callable export on that projected nested
    /// instance. Returns `(nested_idx, inner)` on hit, `None` on miss.
    ///
    /// Both `.` and `#` are accepted as the interface/func separator —
    /// the former mirrors the wasm-cm inspector's dotted rendering and
    /// the wit tooling's punctuation, the latter matches the wire-level
    /// core-module export names wit-bindgen emits
    /// (`wasi:clocks/monotonic-clock@0.2.3#now`). The interface name
    /// itself may contain `.` (versions like `@0.2.3` embed dots), so
    /// we scan the instance-typed export table and match by prefix
    /// rather than splitting on the punctuation first.
    pub(crate) fn project_instance_export(&self, name: &str) -> Option<(usize, String)> {
        for (export_name, binding) in &self.exports {
            let ExportBindingKind::Instance(inst_bind) = &binding.kind else {
                continue;
            };
            let Some(rest) = name.strip_prefix(export_name.as_str()) else {
                continue;
            };
            for sep in ['.', '#'] {
                if let Some(inner) = rest.strip_prefix(sep) {
                    if !inner.is_empty() {
                        // The nested instance is guaranteed to exist
                        // (its `nested_idx` was validated at bind time
                        // in `try_bind_instance_export`); we route
                        // unconditionally and let the nested's own
                        // `call_export` produce a
                        // [`RuntimeError::MissingExport`] keyed on
                        // `inner` if the projection points at a name
                        // the nested has not bound (that in turn is a
                        // cleaner diagnostic than a
                        // `MissingExport(composite)` at the outer).
                        //
                        // Wall 3 (M7 alias follow-through): when the
                        // binding carries a non-empty projection chain
                        // (the outer instance-typed export was
                        // introduced by `alias export instance` on a
                        // sibling's own instance-typed exports),
                        // prepend the chain to `inner` so the sibling's
                        // recursive `project_instance_export` walks
                        // through its own instance-typed exports to
                        // the ultimate sub-instance. Joining with `.`
                        // is safe because the sibling's projection
                        // logic matches by prefix scan and accepts
                        // both `.` and `#`.
                        let composed = if inst_bind.projection.is_empty() {
                            inner.into()
                        } else {
                            let mut acc = String::new();
                            for step in &inst_bind.projection {
                                if !acc.is_empty() {
                                    acc.push('.');
                                }
                                acc.push_str(step);
                            }
                            acc.push('.');
                            acc.push_str(inner);
                            acc
                        };
                        return Some((inst_bind.nested_idx, composed));
                    }
                }
            }
        }
        None
    }

    /// Discharge the pending post-return debt raised by
    /// [`Self::call_export_no_auto_post_return`].
    ///
    /// Invokes the stashed `(post-return)` func with the flat result
    /// values the guest handed back, then clears the debt and
    /// increments [`Self::post_return_invocation_count`]. The
    /// `export_name` argument MUST match the export whose call
    /// currently owes the debt — the runtime enforces LIFO-only
    /// discharge so a caller can't accidentally clear the wrong
    /// debt against a name that happens to type-match.
    ///
    /// # Errors
    ///
    /// - [`RuntimeError::PostReturnDebtViolation`] if no debt is
    ///   currently outstanding, or if `export_name` disagrees with
    ///   the export the debt was raised by.
    /// - [`RuntimeError::Engine`] if the underlying `post-return`
    ///   call itself fails.
    pub fn consume_result_and_post_return(
        &mut self,
        engine: &mut impl HostEngine,
        export_name: &str,
    ) -> Result<(), RuntimeError> {
        // ADR-015 diagnostic-clarity fix (Gap F): name the InstanceOwner
        // so a caller composing multiple RuntimeInstances can tell which
        // one owes the debt from the error string alone. The debt-owning
        // instance is `self`; its ordinal is `self.owner.as_u32()`.
        let owner_id = self.owner.as_u32();
        let debt = self.post_return_debt.take().ok_or_else(|| {
            RuntimeError::PostReturnDebtViolation(alloc::format!(
                "no pending post-return debt to discharge on instance #{owner_id} (called \
                 consume_result_and_post_return for '{export_name}' with no outstanding call)"
            ))
        })?;
        if debt.export_name != export_name {
            let owed = debt.export_name.clone();
            // Put the debt back so a subsequent call with the correct
            // name can still clear it.
            self.post_return_debt = Some(debt);
            return Err(RuntimeError::PostReturnDebtViolation(alloc::format!(
                "post-return debt on instance #{owner_id} is owed by export '{owed}', not \
                 '{export_name}' (LIFO-only discharge)"
            )));
        }
        engine.call(debt.post_return_func, &debt.flat_result_values)?;
        self.post_return_invocation_count = self.post_return_invocation_count.saturating_add(1);
        Ok(())
    }

    /// Shared core between [`Self::call_export`] and
    /// [`Self::call_export_no_auto_post_return`]. Runs the full
    /// lower / call / lift pipeline; returns the lifted result values
    /// AND — if the lift declares a `(post-return)` opt — the
    /// `(func_handle, host_results)` pair the caller still owes.
    /// When there is no post-return opt, the second tuple element is
    /// `None` and there is nothing to discharge.
    ///
    /// Refuses at the top with [`RuntimeError::PostReturnDebtViolation`]
    /// if a prior manual-mode call left debt outstanding — no export
    /// may begin while another export's post-return hasn't fired.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn call_export_core(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        args: &[ComponentValue],
    ) -> Result<CallExportCoreOutcome, RuntimeError> {
        // ADR-015 INV-1: the MAY_ENTER guard is acquired one level up
        // in [`Self::call_export`] / [`Self::call_export_no_auto_post_return`]
        // rather than here — those are the entry points that route
        // Delegate bindings through nested instances, so acquiring the
        // ticket at that layer keeps `self.owner` "active" for the
        // duration of the delegated nested call. See the module doc
        // in `crate::reentrancy` for the enforcement scope.
        //
        // Guard: don't let a new call begin while a prior manual-mode
        // call's post-return is still outstanding.
        //
        // ADR-015 diagnostic-clarity fix (Gap F): name the InstanceOwner
        // so composed instances remain distinguishable in the error string.
        if let Some(pending) = &self.post_return_debt {
            let owed = pending.export_name.clone();
            let owner_id = self.owner.as_u32();
            return Err(RuntimeError::PostReturnDebtViolation(alloc::format!(
                "cannot begin export call '{name}' on instance #{owner_id} while \
                 post-return debt owed by '{owed}' is still outstanding — call \
                 consume_result_and_post_return first"
            )));
        }
        let binding = self
            .exports
            .get(name)
            .ok_or_else(|| RuntimeError::MissingExport(name.into()))?;

        // Take copies of the pieces we need — the closure body below
        // wants `&mut self.engine` in principle but our engine is
        // externally borrowed via the `engine` arg, so we work off
        // handle copies.
        //
        // Only `Local`-flavoured bindings can be driven from
        // `call_export_core` today. `Delegate` bindings (M7
        // cross-component projection) still route through the
        // nested-instance dispatcher which is not wired here —
        // surface a clean Unsupported diagnostic rather than reaching
        // into a variant that would need a different call path.
        let local = match &binding.kind {
            ExportBindingKind::Local(l) => l,
            ExportBindingKind::Delegate(_) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' is a nested-component delegate (M7 composition) — \
                     cross-component invocation through the dispatcher-callback surface is \
                     not yet wired"
                )));
            }
            ExportBindingKind::Instance(_) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}' is instance-typed (Wall 7b) — per-func projection out \
                     of an instance-typed binding is a separate wire; call the projected \
                     export on the underlying nested instance directly"
                )));
            }
            ExportBindingKind::ImportedFunc(b) => {
                // Wall 11 (call_export routing): the shim-component
                // re-export of an outer canon-lift arg. When the
                // outer's canon-lift opts resolved at instantiate
                // time, the binding carries a full [`LocalBinding`]
                // view we can drive through the ordinary marshalling
                // pipeline — same memory/realloc/string-encoding the
                // outer's own canon-lift export would have used
                // (adapter + marshal_plan intentionally NotAttempted /
                // None; the interpreter walker's output is
                // byte-identical for this hop). When the opts didn't
                // resolve, surface the pre-Wall-11 diagnostic and let
                // the sandwich path (which reads `handle` via
                // `imported_func_handle`) stay open.
                let Some(l) = b.local.as_ref() else {
                    let cause = b
                        .local_err
                        .as_deref()
                        .unwrap_or("(no captured resolve_canon_opts error)");
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}' is an Origin::Import re-export bound to a \
                         direct FuncHandle (Wall 11) but the outer's canon-lift did \
                         not supply resolvable canon opts — the call_export routing \
                         path needs a memory/realloc/string-encoding tuple to marshal \
                         through; the sandwich (canon-lower) path remains open. \
                         resolve_canon_opts diagnostic: {cause}"
                    )));
                };
                l
            }
        };
        // M10 R1: prefer the generated adapter when the export has
        // one bound. The adapter's flat signature matches the
        // target's, so the marshalling code that follows sees no
        // difference — only the FuncHandle it calls into.
        //
        // `adapter_available_call_count` bumps unconditionally when
        // a compiled adapter is present. `adapter_used_count` bumps
        // only when the call actually dispatched through the adapter
        // (which today is any time the adapter is present — R1 has
        // no fall-through path once the wiring succeeded at bind
        // time). The two counters were split back when the wiring
        // was deferred; keeping the split lets a future round route
        // some shapes through the interpreter for policy reasons
        // without churning the observability contract.
        // M10 R3 (ADR-007): dispatch decision has two axes.
        //
        // Axis 1 — which core function to invoke:
        // - Adapter compiled AND plan absent (memory-mode fallback,
        //   plan-disabled bench mode, or a genuine plan build error):
        //   route through `adapter_func`. The adapter wraps the target
        //   and is where the R4 fused-mode path will grow real memory
        //   ops.
        // - Adapter compiled AND plan present: the R1/R2 flat-
        //   passthrough body has nothing to add on top of a direct
        //   `core_func` call for the covered arms; skipping the
        //   adapter frame eliminates the wasmtime cross-instance call
        //   boundary cost. See ADR-007 §Consequences.
        // - No adapter: always call `core_func`.
        //
        // Axis 2 — which marshaller: the plan when present, otherwise
        // the interpreter walker. Independent of Axis 1.
        //
        // The counter split preserves observability:
        // `adapter_used_count` continues to mean "adapter frame was on
        // the call path" (so memory-mode fallback keeps its established
        // meaning). `adapter_bypassed_by_plan_count` reports how many
        // calls the plan short-circuited past the adapter frame.
        let marshal_plan = local.marshal_plan.clone();
        let (core_func, used_adapter, bypassed_by_plan) =
            match (&local.adapter, marshal_plan.is_some()) {
                (GeneratedAdapter::Compiled { .. }, true) => (local.core_func, false, true),
                (GeneratedAdapter::Compiled { adapter_func, .. }, false) => {
                    (*adapter_func, true, false)
                }
                (GeneratedAdapter::NotAttempted | GeneratedAdapter::Deferred { .. }, _) => {
                    (local.core_func, false, false)
                }
            };
        let func_ty = local.func_ty.clone();
        let opts = local.canon_opts;
        if used_adapter {
            self.adapter_available_call_count = self.adapter_available_call_count.saturating_add(1);
            self.adapter_used_count = self.adapter_used_count.saturating_add(1);
        }
        if bypassed_by_plan {
            self.adapter_available_call_count = self.adapter_available_call_count.saturating_add(1);
            self.adapter_bypassed_by_plan_count =
                self.adapter_bypassed_by_plan_count.saturating_add(1);
        }
        let component = self.component.clone();

        if args.len() != func_ty.params.len() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "arity mismatch on export '{name}': expected {expected}, got {got}",
                expected = func_ty.params.len(),
                got = args.len(),
            )));
        }
        // §15.9 diag op 27 hot-path trace REMOVED 2026-09-02: the
        // original investigation that needed to know arg[0]'s
        // Borrow(H) discriminant on every entry has landed. The
        // always-on `trace_record(27, ...)` was paying a ring-buffer
        // write + arg[0] pattern-match on every call_export invocation
        // — meaningful cost at 1000s of invokes/frame in a VTK
        // interactive scene. If a future investigation needs the same
        // trace back, re-add it inside a `if !RELEASE_MODE` gate or
        // under a cargo feature flag rather than unconditionally.

        // M12c call-export follow-up: async lifts return a single
        // packed-i32 status word rather than the sync scalar / aggregate
        // / memory-mode flat return, so the sync marshalling walk
        // downstream would either trap or produce garbage. Branch to a
        // dedicated dispatch loop that drives the callback state
        // machine until `task.return` fires and the payload lands in
        // `AsyncTaskTable`. See `docs/m12c-call-export-async-lift.md`.
        if opts.async_lift {
            // Async lifts always take the raw core func, not the
            // generated adapter — the adapter's flat signature was
            // synthesised for the sync scalar / aggregate return
            // shape and won't match the async lift's packed-i32
            // return convention.
            return self.call_export_async_core(
                engine,
                name,
                &component,
                &func_ty,
                args,
                &opts,
                local.core_func,
                marshal_plan.as_deref(),
            );
        }

        // Wall 28h: phase brackets. See `diag_op` at the top of this
        // module for the numeric taxonomy — mirrored in the guest's
        // `wasmcm_runtime_guest::diag::op::MARSHAL_LOWER_ENTER` block.
        engine.diag_probe(diag_op::MARSHAL_LOWER_ENTER, args.len() as u64, 0);

        // ---- Params ----
        //
        // Compute the func's flat-param sequence + tuple layout, then
        // decide Flat vs Memory.
        let mut params_flat_types: Vec<wasmcm_canonical::CoreFlatType> = Vec::new();
        for (_, vt) in &func_ty.params {
            params_flat_types.append(&mut marshal::flatten_vt(&component, vt)?);
        }
        let (params_size, params_align) = params_tuple_layout(&component, &func_ty)?;
        let params_mode = flat_or_memory_params(&params_flat_types, params_size, params_align);

        // Wall 27: build the shared-registry ctx without holding any
        // guard. `ResourceCtx::with_registry` acquires + drops the
        // lock at every leaf handle op, so `call_realloc` and the
        // memory writes below run OUTSIDE any wasmcm-owned guard.
        // Guest canon-resource trampolines invoked during
        // `engine.call` can safely lock the same registry mid-call.
        let host_args: Vec<Value> = {
            let mut resources = marshal::ResourceCtx {
                resources: &self.resources,
                local_to_outer_res: None,
            };
            match params_mode {
                ParamMode::Flat => {
                    // M10 R3 (ADR-007) fast path — use the precompiled
                    // marshal plan when available. Byte-identical result
                    // to the interpreter path below; the win is a shorter
                    // per-call code path (no recursive `flatten_vt`, no
                    // per-label String allocation, no `CoreValue -> Value`
                    // intermediate Vec).
                    if let Some(plan) = marshal_plan.as_ref() {
                        plan::lower_via_plan(plan, args, &mut resources)?
                    } else {
                        let mut flat: Vec<CoreValue> = Vec::new();
                        for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                            let mut sub = marshal::lower_flat_value(
                                &component,
                                vt,
                                val,
                                engine,
                                opts.memory,
                                opts.realloc,
                                opts.string_encoding,
                                &mut resources,
                            )?;
                            flat.append(&mut sub);
                        }
                        marshal::to_host_values(flat)
                    }
                }
                ParamMode::Memory { size, align } => {
                    let memory = opts.memory.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "params spill to memory but no (memory) canon opt was declared".into(),
                        )
                    })?;
                    let realloc = opts.realloc.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "params spill to memory but no (realloc) canon opt was declared".into(),
                        )
                    })?;
                    let base = marshal::call_realloc(engine, realloc, align, size)?;
                    let mut cursor = base;
                    for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                        let fa = marshal_align(&component, vt)?;
                        let fs = marshal_size(&component, vt)?;
                        cursor = wasmcm_canonical::align_up(cursor, fa);
                        marshal::store_value_at(
                            &component,
                            vt,
                            val,
                            engine,
                            memory,
                            cursor,
                            realloc,
                            opts.string_encoding,
                            &mut resources,
                        )?;
                        cursor = cursor.saturating_add(fs);
                    }
                    #[allow(clippy::cast_possible_wrap)]
                    let ptr_arg = Value::I32(base as i32);
                    alloc::vec![ptr_arg]
                }
            }
        };

        engine.diag_probe(diag_op::MARSHAL_LOWER_EXIT, host_args.len() as u64, 0);

        // ---- Call ----
        //
        // Wall 27: the marshalling walk never held a wasmcm-owned
        // guard across `engine.call`; guest-side canon-resource
        // trampolines can freely lock the registry during this call
        // without contending with an outer walker.
        engine.diag_probe(diag_op::ENGINE_CALL_ENTER, host_args.len() as u64, 0);
        let host_results = engine.call(core_func, &host_args)?;
        engine.diag_probe(diag_op::ENGINE_CALL_EXIT, host_results.len() as u64, 0);

        engine.diag_probe(diag_op::MARSHAL_LIFT_ENTER, host_results.len() as u64, 0);

        // ---- Results ----
        let result_ty = func_ty.result.clone();
        let result_flat_types: Vec<wasmcm_canonical::CoreFlatType> = match &result_ty {
            None => Vec::new(),
            Some(vt) => marshal::flatten_vt(&component, vt)?,
        };
        let (results_size, results_align) = match &result_ty {
            None => (0, 1),
            Some(vt) => (
                marshal_size(&component, vt)?,
                marshal_align(&component, vt)?,
            ),
        };
        let results_mode = flat_or_memory_results(&result_flat_types, results_size, results_align);

        // Wall 27: same shape as the lower phase above. `ResourceCtx`
        // no longer borrows from a live guard; per-leaf locking sits
        // inside `with_registry`.
        let out: Vec<ComponentValue> = {
            let mut resources = marshal::ResourceCtx {
                resources: &self.resources,
                local_to_outer_res: None,
            };
            match (&result_ty, results_mode) {
                (None, _) => {
                    if !host_results.is_empty() {
                        return Err(RuntimeError::Unsupported(alloc::format!(
                            "export '{name}' returned {n} core values but its component \
                             signature has no result",
                            n = host_results.len(),
                        )));
                    }
                    Vec::new()
                }
                (Some(vt), ParamMode::Flat) => {
                    // M10 R3 fast path (mirror of the lower side above).
                    // The plan's lift emits positional field labels;
                    // `plan::apply_result_labels` patches the declared
                    // labels back in from the func type so the caller-
                    // facing ComponentValue is bit-identical to the
                    // interpreter path.
                    if let Some(plan) = marshal_plan.as_ref() {
                        // R3: the plan pre-encoded declared field labels
                        // into the EnterRecord op, so the lifted value
                        // already carries the same labels the interpreter
                        // would produce; no post-lift walk needed.
                        let _ = vt;
                        if let Some(lifted) =
                            plan::lift_via_plan(plan, &host_results, &mut resources)?
                        {
                            alloc::vec![lifted]
                        } else {
                            alloc::vec![]
                        }
                    } else {
                        let core_vals = marshal::from_host_values(&host_results)?;
                        let mut cursor = 0usize;
                        let lifted = marshal::lift_flat_value(
                            &component,
                            vt,
                            &core_vals,
                            &mut cursor,
                            engine,
                            opts.memory,
                            opts.string_encoding,
                            &mut resources,
                        )?;
                        alloc::vec![lifted]
                    }
                }
                (Some(vt), ParamMode::Memory { .. }) => {
                    let memory = opts.memory.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "result spills to memory but no (memory) canon opt was declared".into(),
                        )
                    })?;
                    let ptr = match host_results.as_slice() {
                        [Value::I32(p)] => {
                            #[allow(clippy::cast_sign_loss)]
                            {
                                *p as u32
                            }
                        }
                        other => {
                            return Err(RuntimeError::Unsupported(alloc::format!(
                                "memory-mode result expects one i32 pointer, got {n} core values",
                                n = other.len()
                            )));
                        }
                    };
                    let lifted = marshal::load_value_at(
                        &component,
                        vt,
                        engine,
                        memory,
                        ptr,
                        opts.string_encoding,
                        &mut resources,
                    )?;
                    alloc::vec![lifted]
                }
            }
        };
        engine.diag_probe(diag_op::MARSHAL_LIFT_EXIT, out.len() as u64, 0);

        // ---- M5 post-return (delegated to caller) ----
        //
        // Per CanonicalABI.md §canon lift, when a lifted export
        // declares a `(post-return)` opt, the runtime MUST invoke
        // that func AFTER the caller has consumed the returned
        // values so the guest can reclaim any memory it realloc'd
        // for the return payload. The post-return receives the same
        // flat core values the lift returned.
        //
        // `call_export_core` returns the (func, flat_values) pair
        // for the caller to sequence — `call_export` fires it
        // immediately (automatic mode), while
        // `call_export_no_auto_post_return` stashes it as debt on the
        // instance (manual mode).
        let post_return_ctx = opts
            .post_return
            .map(|post_return_func| (post_return_func, host_results));

        Ok((out, post_return_ctx))
    }

    /// M12c call-export follow-up — dispatch loop for async lifts.
    ///
    /// The async lift ABI differs from the sync path on the return
    /// side only: the core func returns a single packed-i32 status
    /// word instead of a flat scalar / aggregate / memory-mode value.
    /// The lift's payload (if any) leaves the guest through the
    /// `task.return` trampoline, which stashes a `ComponentValue`
    /// into [`AsyncTaskTable`] out-of-band. This method:
    ///
    ///   1. Marshals params byte-identically to the sync path.
    ///   2. Invokes the async lift's core func, ignoring the packed
    ///      status word — the guest's own body-side `task.return`
    ///      call is the load-bearing signal.
    ///   3. Short-circuits when [`Self::task_return_completed`] fires,
    ///      which happens for any lift whose body invokes `task.return`
    ///      before returning to the runtime (the common M12c
    ///      "synchronous body" shape wit-bindgen 0.60 emits for an
    ///      `async fn` whose future resolves immediately).
    ///   4. If task.return has NOT fired after the initial call and a
    ///      callback is bound, drives the callback state machine per
    ///      the design doc §5.3 until [`Self::task_return_completed`]
    ///      goes true or the callback loop hits an unsupported wait
    ///      state (surfaced as a clean `Unsupported` diagnostic
    ///      naming the export).
    ///   5. Retrieves the value via [`Self::take_task_return`] and
    ///      wraps it as the lifted result.
    ///
    /// Non-goals for this M12c-follow-up implementation (per design
    /// §10): interleaved subtasks, backpressure-triggered pauses,
    /// host-initiated cancellation, stream reads inside the lift
    /// body, and lifts with `opts.callback = None` (rejected with an
    /// Unsupported diagnostic — every wit-bindgen 0.60 async emit
    /// pairs `async_` with a callback).
    ///
    /// # `post_return` on async lifts
    ///
    /// Refused for M12c: no fixture covers the async lifecycle point
    /// for `post_return` and defaulting to the sync path's timing
    /// (after caller consumes the value) is a guess. Surfaces as an
    /// explicit `Unsupported` diagnostic if a component declares
    /// `async_ + post_return`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn call_export_async_core(
        &mut self,
        engine: &mut impl HostEngine,
        name: &str,
        component: &Arc<Component>,
        func_ty: &FuncType,
        args: &[ComponentValue],
        opts: &ResolvedCanonOpts,
        core_func: FuncHandle,
        marshal_plan: Option<&plan::MarshalPlan>,
    ) -> Result<CallExportCoreOutcome, RuntimeError> {
        // §10 non-goal 5: refuse async lifts without a callback. wit-
        // bindgen 0.60 always pairs `async_` with `callback`; a lift
        // declaring `async_ = true, callback = None` is a producer-
        // side error we can't drive the state machine for.
        let callback = opts.callback.ok_or_else(|| {
            RuntimeError::Unsupported(alloc::format!(
                "export '{name}' declares opts.async_ (or opts.always_task_return) but no \
                 opts.callback — the M12c call-export loop needs the callback to sequence \
                 the async state machine. wit-bindgen 0.60 pairs both; a lift with async \
                 but no callback is a producer-side error."
            ))
        })?;

        // §10 non-goal (post-return): refuse until the async lifecycle
        // point for post_return is fixture-verified. Sync path invokes
        // post_return after caller consumes; whether the async path
        // fires at the same point (after `take_task_return`) is a
        // Canon-spec-defined assumption not yet exercised.
        if opts.post_return.is_some() {
            return Err(RuntimeError::Unsupported(alloc::format!(
                "export '{name}' declares opts.async_ + opts.post_return: async post_return \
                 follow-up not wired in this M12c pass — no fixture covers the lifecycle \
                 timing. Sync post_return works; async is deferred."
            )));
        }

        // Tier-B: allocate a fresh task id and mark it current for the
        // whole lift + callback loop. Every `context.set`/`context.get`
        // from the guest keys against this id via the trampolines
        // synthesized in `synthesize_context_{get,set}_trampoline`, so
        // a JSPI-driven callback re-entry that unwinds the wasm-cm
        // host stack still reads the pointer the lift stashed. Task-#14
        // audit's per-lift reset is subsumed by this begin/end pair.
        //
        // Scope guard ends the task on any exit path (success, `?`
        // error, or the callback-cap timeout) — leaving a task
        // in-flight would cause the next call_export_async_core to
        // trip `begin_task`'s single-task-per-runtime debug_assert.
        let _task_id = self.async_task.lock().begin_task();
        let _task_guard = AsyncTaskGuard {
            table: Arc::clone(&self.async_task),
        };

        // ---- Params (byte-identical to the sync path in
        // `call_export_core`) ----
        let mut params_flat_types: Vec<wasmcm_canonical::CoreFlatType> = Vec::new();
        for (_, vt) in &func_ty.params {
            params_flat_types.append(&mut marshal::flatten_vt(component, vt)?);
        }
        let (params_size, params_align) = params_tuple_layout(component, func_ty)?;
        let params_mode = flat_or_memory_params(&params_flat_types, params_size, params_align);

        let host_args: Vec<Value> = {
            let mut resources = marshal::ResourceCtx {
                resources: &self.resources,
                local_to_outer_res: None,
            };
            match params_mode {
                ParamMode::Flat => {
                    if let Some(plan) = marshal_plan {
                        plan::lower_via_plan(plan, args, &mut resources)?
                    } else {
                        let mut flat: Vec<CoreValue> = Vec::new();
                        for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                            let mut sub = marshal::lower_flat_value(
                                component,
                                vt,
                                val,
                                engine,
                                opts.memory,
                                opts.realloc,
                                opts.string_encoding,
                                &mut resources,
                            )?;
                            flat.append(&mut sub);
                        }
                        marshal::to_host_values(flat)
                    }
                }
                ParamMode::Memory { size, align } => {
                    let memory = opts.memory.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "async-lift params spill to memory but no (memory) canon opt was declared".into(),
                        )
                    })?;
                    let realloc = opts.realloc.ok_or_else(|| {
                        RuntimeError::Unsupported(
                            "async-lift params spill to memory but no (realloc) canon opt was declared"
                                .into(),
                        )
                    })?;
                    let base = marshal::call_realloc(engine, realloc, align, size)?;
                    let mut cursor = base;
                    for ((_, vt), val) in func_ty.params.iter().zip(args.iter()) {
                        let fa = marshal_align(component, vt)?;
                        let fs = marshal_size(component, vt)?;
                        cursor = wasmcm_canonical::align_up(cursor, fa);
                        marshal::store_value_at(
                            component,
                            vt,
                            val,
                            engine,
                            memory,
                            cursor,
                            realloc,
                            opts.string_encoding,
                            &mut resources,
                        )?;
                        cursor = cursor.saturating_add(fs);
                    }
                    #[allow(clippy::cast_possible_wrap)]
                    let ptr_arg = Value::I32(base as i32);
                    alloc::vec![ptr_arg]
                }
            }
        };

        // ---- Initial async-lift invocation ----
        //
        // Return convention per Canon.md §Async lift is a single packed
        // i32 whose low bits carry a `SubtaskState`-shaped code and
        // whose high bits carry a waitable handle when the state is a
        // wait state. The `RETURNED` state carries handle=0 because the
        // runtime consults `AsyncTaskTable::take_return_value` for the
        // payload; the design doc's earlier "three-word return"
        // description was pre-verification and is retracted in §15.1
        // of `docs/m12c-call-export-async-lift.md`.
        //
        // We don't currently unpack the status word: for the M12c
        // single-task synchronous body shape (the only shape this pass
        // covers — see §10 non-goals for what's out of scope), the
        // guest's lift body invokes `task.return` before returning, so
        // `task_return_completed()` is `true` after this call and the
        // callback loop below no-ops on iteration 1. Documenting the
        // packed-status semantics here so a future extension for
        // scheduler-driven bodies has the wire evidence in reach.
        let _packed_status = engine.call(core_func, &host_args)?;

        // ---- Callback state-machine loop ----
        //
        // Per design doc §5.3: check `task_return_completed` first. In
        // the M12c synchronous-body shape (foo/bar in the fixture,
        // counter's mount/command in the parent's guest) this short-
        // circuits on iteration 1 and the callback is never invoked.
        //
        // Otherwise, decode the callback's return code and dispatch
        // the next event accordingly. wit-bindgen 0.44 encodes the
        // guest's next-state request in the return word:
        //
        //   low 4 bits: CALLBACK_CODE_{EXIT, YIELD, WAIT, POLL}
        //   high bits (WAIT/POLL only): waitable-set handle to wait on
        //
        // Per `~/.cargo/registry/.../wit-bindgen-rt-0.44.0/src/async_support.rs`
        // lines 306-309. The callback ABI is `(event: i32,
        // waitable_handle: i32, code: i32) -> i32` per
        // `docs/m12c-call-export-async-lift.md` §15.2 (wire-verified).
        //
        // Actions:
        //   * EXIT → break; the guest is done (task.return likely
        //     already fired, or the guest is exiting from a cancel).
        //   * YIELD → re-invoke with EVENT_NONE (waker-driven self-
        //     reschedule); resets the consecutive-NONE cap.
        //   * WAIT | POLL → extract set handle, drain the local wake
        //     queue for that set (populated by `fire_wake_on_sets`).
        //     If a wake is ready, re-invoke with (ordinal, waitable,
        //     code). If empty on WAIT, we have no scheduler on the
        //     stack — refuse with a diagnostic. If empty on POLL,
        //     tick EVENT_NONE (POLL asks "is anything ready?" and
        //     tolerates "no").
        //
        // The cap counts CONSECUTIVE EVENT_NONE ticks without
        // progress — YIELD and wake-fed WAIT/POLL don't trip it.
        // Prevents both hangs and misclassification of legitimate
        // event-driven progress.
        //
        // Constants match wit-bindgen-rt 0.44:
        const CALLBACK_CODE_EXIT: i32 = 0;
        const CALLBACK_CODE_YIELD: i32 = 1;
        const CALLBACK_CODE_WAIT: i32 = 2;
        const CALLBACK_CODE_POLL: i32 = 3;
        const CALLBACK_CODE_MASK: i32 = 0xf;
        const CONSECUTIVE_NONE_CAP: u32 = 8;

        let mut consecutive_none: u32 = 0;
        // Prime with EVENT_NONE — wit-bindgen's `start_task` also
        // begins with EVENT_NONE from its inline callback invocation
        // (async_support.rs:374), so this matches the shape the guest
        // already saw when its wrapper returned control to us.
        #[allow(clippy::cast_possible_wrap)]
        let mut next_event: (i32, i32, i32) = (waitable_event::NONE as i32, 0, 0);
        while !self.task_return_completed() {
            let cb_rets = engine.call(
                callback,
                &[
                    Value::I32(next_event.0),
                    Value::I32(next_event.1),
                    Value::I32(next_event.2),
                ],
            )?;
            let cb_ret = match cb_rets.first() {
                Some(Value::I32(x)) => *x,
                _ => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}': async callback returned no i32 (got {n} values)",
                        n = cb_rets.len(),
                    )));
                }
            };
            match cb_ret & CALLBACK_CODE_MASK {
                CALLBACK_CODE_EXIT => break,
                CALLBACK_CODE_YIELD => {
                    #[allow(clippy::cast_possible_wrap)]
                    {
                        next_event = (waitable_event::NONE as i32, 0, 0);
                    }
                    consecutive_none = 0;
                }
                code @ (CALLBACK_CODE_WAIT | CALLBACK_CODE_POLL) => {
                    #[allow(clippy::cast_sign_loss)]
                    let set_handle = (cb_ret >> 4) as u32;
                    match self.drain_wake_for_set(set_handle) {
                        Some((ordinal, waitable, payload_code)) => {
                            #[allow(clippy::cast_possible_wrap)]
                            {
                                next_event = (ordinal as i32, waitable as i32, payload_code as i32);
                            }
                            consecutive_none = 0;
                        }
                        None if code == CALLBACK_CODE_POLL => {
                            #[allow(clippy::cast_possible_wrap)]
                            {
                                next_event = (waitable_event::NONE as i32, 0, 0);
                            }
                            consecutive_none = consecutive_none.saturating_add(1);
                        }
                        None => {
                            return Err(RuntimeError::Unsupported(alloc::format!(
                                "export '{name}': callback requested WAIT on set \
                                 0x{set_handle:x} with no wake ready and no scheduler on the \
                                 stack. M12e-beta.4 follow-up. See \
                                 docs/m12c-call-export-async-lift.md §15.8."
                            )));
                        }
                    }
                }
                other => {
                    return Err(RuntimeError::Unsupported(alloc::format!(
                        "export '{name}': callback returned unknown code {other} (raw \
                         cb_ret=0x{cb_ret:x}); wit-bindgen-rt 0.44 defines EXIT=0, \
                         YIELD=1, WAIT=2, POLL=3."
                    )));
                }
            }
            if consecutive_none >= CONSECUTIVE_NONE_CAP {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}': {CONSECUTIVE_NONE_CAP} consecutive EVENT_NONE polls \
                     without task.return or a wake — guest appears stuck. Suggests a \
                     wake source (host stream.write, subtask return) never fired."
                )));
            }
        }

        // ---- Take the captured task.return payload ----
        //
        // `synthesize_task_return_trampoline` (`lib.rs:8017`) captured
        // a fully-lifted `ComponentValue` into `AsyncTaskTable` when
        // the guest called `task.return` from the lift body — no
        // additional marshalling is needed here.
        //
        // A lift declaring `always_task_return = true` MUST invoke
        // `task.return` before returning; a lift with `async_ = true`
        // that returns unit-shaped may skip `task.return` entirely.
        // We treat "no capture and no declared result" as an empty
        // return; "no capture but a declared result" is a guest bug
        // (the lift finished without producing the value it promised)
        // and surfaces as an `Unsupported` diagnostic naming the export.
        let captured = self.take_task_return();
        let out: Vec<ComponentValue> = match (func_ty.result.as_ref(), captured) {
            (None, None) => Vec::new(),
            (Some(_), Some(v)) => alloc::vec![v],
            (Some(vt), None) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}': async lift declared result type {vt:?} but never \
                     called `task.return` before completion — either the guest body \
                     exited without producing the promised value or the task.return \
                     trampoline is not synthesised on this instance"
                )));
            }
            (None, Some(_)) => {
                return Err(RuntimeError::Unsupported(alloc::format!(
                    "export '{name}': async lift declared no result type but the guest \
                     called `task.return` with a value — producer-side type mismatch"
                )));
            }
        };

        // No post-return on async lifts (refused above).
        Ok((out, None))
    }
}
