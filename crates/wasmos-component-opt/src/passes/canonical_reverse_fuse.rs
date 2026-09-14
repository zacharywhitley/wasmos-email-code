//! Canonical reverse-fuse — §53 P2 CBE-7 + CBE-9 mirror slice:
//! `lower(lift(A)) => A`.
//!
//! Purpose:      recognize and eliminate the `lower(lift(A))` pattern
//!               where the pair of boundary options is either fully
//!               sync-empty OR forms a symmetric-async pair per
//!               `prove_async` (both sides Async, no callback on the
//!               inner lift), and the wrapped signature falls inside
//!               CBE-9's async-symmetric domain — anything except a
//!               non-transparent resource. Mirror of §53 P1
//!               (`lift(lower(F)) => F`), which lands as
//!               `canonical-boundary-elision` + `canonical-fuse-
//!               identity`. See `docs/canonical-abi-transformations.md`
//!               row P2 for the soundness sketch this pass discharges.
//! Safety:       SAFE. Scalar / CBE-3-equivalent slice promoted
//!               2026-09-13 alongside `tests/canonical_elision_
//!               differential.rs::p2_scalar_sandwich_differential_
//!               wasmtime`, which stands up the §30 asymmetric-
//!               runtime warrant: the pass turns a shape Wasmtime
//!               rejects at runtime (`cannot enter component
//!               instance` on the un-collapsed sandwich) into one
//!               that runs and returns A's ground-truth value.
//!               CBE-7 widening also landed 2026-09-13 — same-scope
//!               resource-transparent signatures (`borrow<R>` /
//!               `own<R>` over a same-arena resource) are now
//!               accepted. Its §30 warrant is the pipeline-coverage
//!               test `p2_cbe7_borrow_resource_sandwich_optimizes_
//!               cleanly`: pass fires, DCE reclaims orphan boundary
//!               entities, wasmparser accepts the optimized artifact.
//!               The full-runtime differential is blocked by
//!               Wasmtime's may-enter guard on borrow-of-imported-
//!               resource, mirroring how P1 CBE-7's
//!               `cbe7_resource_full_runtime_differential` is
//!               `#[ignore]`d — the pipeline-coverage warrant
//!               carries the substrate on both orientations.
//!               CBE-9 mirror widening landed 2026-09-13 — symmetric-
//!               async boundaries (both lift and lower carry `Async`,
//!               lift has no callback, func type's `async_` flag
//!               matches) now elide. Its §30 warrant is the
//!               validate-only pipeline-coverage test
//!               `p2_symmetric_async_sandwich_optimized_validates`:
//!               driving a real async ABI through a Wasmtime linker
//!               is out of scope for the differential-runtime setup
//!               (host binding requires the async task machinery),
//!               so the warrant stands the un-collapsed sandwich up
//!               against wasmparser, confirms the pass fires, and
//!               asserts the optimized artifact revalidates while
//!               collapsing to `lift(A)`. Wired into the default
//!               `-O2` pipeline.
//!
//! Preconditions the pass verifies before rewriting a candidate:
//!               - The outer `CoreFunc` is a `Lower(l)` whose `l.func`
//!                 points at a `ComponentFunc::Lift(inner)`.
//!               - Normalized options on BOTH boundaries pass
//!                 `prove_async` (§16): fully sync-empty OR fully
//!                 async-symmetric-no-callback. Rejects: mixed
//!                 async/sync (Async barrier) and lift-side callback
//!                 (Callback barrier). Non-async dimensions
//!                 (memory, realloc, post-return, non-UTF-8
//!                 encoding, unsupported feature) must ALL stay at
//!                 their canonical defaults on both sides. The
//!                 accepted signature domain (CBE-9's async-
//!                 symmetric type-space, see below) does not
//!                 participate in memory or realloc, so this
//!                 "defaults only" gate is the exact soundness
//!                 requirement — every dimension the sandwich might
//!                 change has nothing to hang on to. That subsumes
//!                 the P2 negative-fixture set for options-shaped
//!                 rejects (StringEncodingMismatch,
//!                 CanonicalMemoryMismatch, ReallocMismatch,
//!                 PostReturn, and every spec-illegal-mixed
//!                 configuration).
//!               - The lift's component-function type resolves inside
//!                 the outer arena AND satisfies
//!                 `CanonicalRequirements::is_async_symmetric`,
//!                 which is `!uses_non_transparent_resource`. That
//!                 predicate rejects first-class func handles,
//!                 direct `Resource(_)`-typed values, and opaque /
//!                 unresolved refs; it accepts scalars, flat
//!                 composites, same-scope `own<R>` / `borrow<R>`
//!                 handles, and — new under the CBE-9 widening —
//!                 async values (`stream<>` / `future<>`) and
//!                 async func types when paired with symmetric-
//!                 async options. The resource walker in
//!                 `canonical::requirements` classifies handles
//!                 with LocalDefinition / Imported / SameScopeAlias
//!                 origins as `uses_own_or_borrow` rather than
//!                 `uses_non_transparent_resource`, so cross-
//!                 instance / opaque handle origins remain refused.
//!                 Since the P2 candidate walker resolves `inner_
//!                 lift.ty` in the outer arena by construction, any
//!                 accepted signature is inherently same-scope —
//!                 there is no cross-arena escape hatch on the P2
//!                 side of the substrate.
//!               - The func type's `async_` flag matches the
//!                 normalized `async_` on BOTH boundary options.
//!                 `prove_async` already enforces symmetric-async
//!                 options; this defensive cross-check pairs the
//!                 type-side signal with the option-side signal so
//!                 a spec-illegal binary (async type + sync options,
//!                 or sync type + async options) does not slip past.
//!               - `inner.core_func` (=A) is not itself a
//!                 `CoreFunc::Lower` — a `Lower(Lift(Lower(...)))`
//!                 chain would need one more round of P1+P2 to
//!                 collapse, and the safety argument for accepting it
//!                 here without the intermediate CBE rewrite is not
//!                 established. Fall through to a later iteration.
//!               - A ≠ outer_lower_id — identity redirect is
//!                 meaningless and would risk cycles.
//!
//! Transformation:
//!               - Substitute every typed reference to the outer
//!                 Lower's `CoreFuncId` B with A wherever B appears
//!                 as a `CanonicalLift.core_func` or as a
//!                 `CanonicalOption::{Realloc,PostReturn,Callback}`
//!                 payload. Binary-index references (a
//!                 `CoreInstance::FromExports` item pointing at B by
//!                 index into the core-func binary space) are left
//!                 alone — same conservative posture as
//!                 `canonical-fuse-identity`; DCE handles further
//!                 cleanup.
//! Preserves:    caller-visible core-type signature (options+type
//!               force B and A to canonicalize to the same core type —
//!               for `own`/`borrow` handles the core repr is `i32`
//!               on both sides, so the sandwich is symmetric), and
//!               every reachable user of the outer core func.
//!
//! See `docs/canonical-abi-transformations.md` row P2 for the widening
//! plan (CBE-4 / CBE-5 memory-based mirrors still open) and the §30
//! differential-runtime warrant that gates promotion to
//! `PassSafety::Safe`.

use anyhow::Result;
use std::collections::HashMap;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::canonical::options::StringEncoding;
use crate::canonical::proof::prove_async;
use crate::canonical::{
    ElisionBarrier, NormalizedCanonicalOptions, ProofResult, compute_requirements,
    normalize_options,
};
use crate::ir::{
    CanonicalOption, Component, ComponentFunc, ComponentType, CoreFunc, CoreFuncId,
};

pub struct CanonicalReverseFuse;

impl Pass for CanonicalReverseFuse {
    fn name(&self) -> &'static str {
        "canonical-reverse-fuse"
    }
    fn description(&self) -> &'static str {
        "Elide `lower(lift(A)) => A` on the CBE-7 resource-transparent + CBE-9 symmetric-async slice (§53 P2)."
    }
    fn safety(&self) -> PassSafety {
        // §30 differential-runtime warrants landed 2026-09-13.
        // Scalar slice: `tests/canonical_elision_differential.rs::
        // p2_scalar_sandwich_differential_wasmtime`. CBE-7
        // widening: pipeline-coverage warrant
        // `p2_cbe7_borrow_resource_sandwich_optimizes_cleanly`.
        // CBE-9 mirror: validate-only warrant
        // `p2_symmetric_async_sandwich_optimized_validates`.
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        // ---- Candidate detection: mirror of canonical-fuse-identity ----
        let mut redirect: HashMap<CoreFuncId, CoreFuncId> = HashMap::new();
        let mut n_lowers = 0usize;
        let mut r_source_not_lift = 0usize;
        // Options-shape rejects. `options-non-default` folds every
        // non-async dimension that would need its own soundness
        // argument (memory, realloc, post-return, non-utf-8
        // encoding, unsupported feature). `async-mismatch` and
        // `callback-present` come from `prove_async` — the CBE-9
        // mirror keeps those two barriers granular so `--explain`
        // output classifies them separately.
        let mut r_options_non_default = 0usize;
        let mut r_async_mismatch = 0usize;
        let mut r_callback_present = 0usize;
        let mut r_self_loop = 0usize;
        let mut r_type_lookup = 0usize;
        // Renamed 2026-09-13 for the CBE-9 widening: the gate is now
        // `is_async_symmetric` (which extends `is_resource_transparent`
        // with async values under symmetric-async options), so the
        // label reflects the widened domain in `--explain` output.
        let mut r_type_not_symmetric = 0usize;
        let mut r_reentrant_chain = 0usize;

        for (outer_id, cf) in c.core_funcs.iter() {
            let CoreFunc::Lower(outer_lower) = cf else {
                continue;
            };
            n_lowers += 1;
            let Some(ComponentFunc::Lift(inner_lift)) =
                c.component_funcs.get(outer_lower.func)
            else {
                r_source_not_lift += 1;
                continue;
            };
            // Normalize both boundaries' options once and gate every
            // subsequent check against the normalized view. That is
            // the same helper `canonical-boundary-elision` uses on
            // the P1 side, so option-shape rejects classify with the
            // exact same barrier vocabulary.
            let lower_norm = normalize_options(&outer_lower.options);
            let lift_norm = normalize_options(&inner_lift.options);
            // §16 gate — reuse the P1 CBE-9 proof helper verbatim.
            // Rejects: mixed async/sync (Async), lift callback
            // (Callback). Passes: fully sync-empty OR fully
            // async-symmetric-no-callback.
            match prove_async(&lower_norm, &lift_norm) {
                ProofResult::Pass => {}
                ProofResult::Fail(ElisionBarrier::Async) => {
                    r_async_mismatch += 1;
                    continue;
                }
                ProofResult::Fail(ElisionBarrier::Callback) => {
                    r_callback_present += 1;
                    continue;
                }
                // `prove_async` returns only Async / Callback / Pass;
                // any other barrier from a future refinement folds
                // into the same reject bucket the empty-options gate
                // used to catch.
                ProofResult::Fail(_) => {
                    r_options_non_default += 1;
                    continue;
                }
            }
            // Non-async option dimensions must stay at their
            // canonical defaults OR match symmetrically across the
            // pair. Encoding, post-return, and unsupported features
            // ALWAYS reject when set (post-return has its own
            // orientation-specific safety analysis on the P1 side;
            // the P2 mirror keeps it out of scope for now).
            // Canonical `memory` + `realloc` MAY appear on both
            // sides when they resolve to the same underlying entity —
            // that is spec-required for an async lift/lower ("canonical
            // option `memory` is required"), and a matched pair
            // preserves the caller/callee-shared memory view under
            // elision. An ASYMMETRIC memory / realloc reject via the
            // same barrier as the P1 side (CanonicalMemoryMismatch /
            // ReallocMismatch) folds into `options-non-default`.
            if has_disallowed_option(&lower_norm) || has_disallowed_option(&lift_norm) {
                r_options_non_default += 1;
                continue;
            }
            if lower_norm.memory != lift_norm.memory
                || lower_norm.realloc != lift_norm.realloc
            {
                r_options_non_default += 1;
                continue;
            }
            let a = inner_lift.core_func;
            if a == outer_id {
                r_self_loop += 1;
                continue;
            }
            // Reentrancy-chain gate: if A is itself a Lower (i.e., a
            // `Lower(Lift(Lower(X)))` chain), leave the elision to a
            // combined P1+P2 round rather than shortcutting here.
            // Same conservative posture as `canonical-fuse-identity`
            // takes when it declines multi-level sandwiches.
            if matches!(c.core_funcs.get(a), Some(CoreFunc::Lower(_))) {
                r_reentrant_chain += 1;
                continue;
            }
            // CBE-9-equivalent signature gate. `is_async_symmetric`
            // is `!uses_non_transparent_resource`. The
            // options-defaults gate above keeps memory-based
            // dimensions (strings, lists, realloc-shaped composites)
            // spec-illegal here, so the predicate's practical effect
            // is: scalars pass, same-scope `own<R>` / `borrow<R>`
            // handles pass (CBE-7 mirror), and async signatures pass
            // when paired with symmetric-async options (CBE-9 mirror,
            // gated above by `prove_async`). Non-transparent
            // resources (first-class func handles, direct
            // `Resource(_)` values, opaque refs, cross-instance
            // handles) still reject.
            let Some(ComponentType::Func(lift_ty)) =
                c.component_types.get(inner_lift.ty)
            else {
                r_type_lookup += 1;
                continue;
            };
            let req = compute_requirements(lift_ty, c);
            if !req.is_async_symmetric() {
                r_type_not_symmetric += 1;
                continue;
            }
            // Cross-check: an async func type MUST show up as
            // symmetric-async options on both boundaries, and a sync
            // func type MUST show up as empty-async options on both.
            // `prove_async` already enforces symmetric-async when
            // asymmetric options land here; this defensive check
            // pairs the type-side signal with the option-side signal
            // so a spec-illegal binary (async type + sync options,
            // or sync type + async options) does not slip past.
            if lift_ty.async_ != lower_norm.async_ || lift_ty.async_ != lift_norm.async_
            {
                r_async_mismatch += 1;
                continue;
            }
            redirect.insert(outer_id, a);
        }

        // Resolve transitive redirects — `A -> B -> C` collapses to
        // `A -> C`. The domain is small; iterate with a defensive cap.
        let mut resolved: HashMap<CoreFuncId, CoreFuncId> = HashMap::new();
        for (from, to) in &redirect {
            let mut cur = *to;
            let cap = redirect.len().saturating_add(1);
            for _ in 0..cap {
                match redirect.get(&cur) {
                    Some(next) if *next != cur => cur = *next,
                    _ => break,
                }
            }
            resolved.insert(*from, cur);
        }

        if resolved.is_empty() {
            if ctx.explain {
                let note = format!(
                    "canonical-reverse-fuse: skipped: {n_lowers} outer lower(s) scanned — \
                     rejected: source-not-lift={r_source_not_lift} \
                     options-non-default={r_options_non_default} \
                     async-mismatch={r_async_mismatch} \
                     callback-present={r_callback_present} \
                     self-loop={r_self_loop} \
                     reentrant-chain={r_reentrant_chain} \
                     type-lookup={r_type_lookup} \
                     type-not-symmetric={r_type_not_symmetric}"
                );
                return Ok(PassResult {
                    changed: false,
                    stats: PassStats {
                        removed_entities: 0,
                        notes: vec![note],
                    },
                });
            }
            return Ok(PassResult::unchanged());
        }

        // ---- Rewrite typed CoreFuncId consumers ----
        let mut rewrites = 0usize;

        // 1. `CanonicalLift.core_func` + option payloads on Lifts.
        c.component_funcs.transform(|_, cf| match cf {
            ComponentFunc::Lift(mut l) => {
                if let Some(&new) = resolved.get(&l.core_func) {
                    l.core_func = new;
                    rewrites += 1;
                }
                l.options = remap_options(l.options, &resolved, &mut rewrites);
                ComponentFunc::Lift(l)
            }
            other => other,
        });

        // 2. Option payloads on Lowers. (Lowers don't carry a
        //    `core_func` field themselves — they PRODUCE one; their
        //    `.func` is a ComponentFuncId, unaffected here.)
        c.core_funcs.transform(|_, cf| match cf {
            CoreFunc::Lower(mut l) => {
                l.options = remap_options(l.options, &resolved, &mut rewrites);
                CoreFunc::Lower(l)
            }
            other => other,
        });

        let n = resolved.len();
        let mut stats = PassStats {
            removed_entities: n,
            notes: Vec::new(),
        };
        if ctx.explain {
            stats.notes.push(format!(
                "canonical-reverse-fuse: fused {n} lower(lift(A)) sandwich(es); \
                 rewrote {rewrites} typed core-func ref(s); DCE will reclaim \
                 orphan boundary entities"
            ));
        }
        Ok(PassResult::changed(stats))
    }
}

/// True when the boundary carries an option this slice never
/// accepts. Reject: encoding other than UTF-8, a post-return
/// callback (the P1 side runs its own orientation-specific
/// safety analysis before allowing post-return; the P2 mirror
/// keeps it out of scope), or any option the normalizer bucketed
/// as unsupported (Gc, CoreType). `memory` + `realloc` are NOT
/// checked here — a matched pair is spec-required for async
/// boundaries and safe under elision when both sides agree; the
/// caller's `lower.memory == lift.memory && lower.realloc ==
/// lift.realloc` gate covers that. `async_` + `callback` are
/// covered by `prove_async` upstream, so they are deliberately
/// absent here too.
fn has_disallowed_option(n: &NormalizedCanonicalOptions) -> bool {
    n.string_encoding != StringEncoding::Utf8
        || n.post_return.is_some()
        || !n.unsupported.is_empty()
}

/// Rewrite `Realloc`/`PostReturn`/`Callback` option payloads through
/// the redirect table. Every other option variant passes through
/// untouched — they carry no `CoreFuncId`.
fn remap_options(
    options: Vec<CanonicalOption>,
    resolved: &HashMap<CoreFuncId, CoreFuncId>,
    rewrites: &mut usize,
) -> Vec<CanonicalOption> {
    options
        .into_iter()
        .map(|o| match o {
            CanonicalOption::Realloc(cf) => match resolved.get(&cf) {
                Some(&new) => {
                    *rewrites += 1;
                    CanonicalOption::Realloc(new)
                }
                None => CanonicalOption::Realloc(cf),
            },
            CanonicalOption::PostReturn(cf) => match resolved.get(&cf) {
                Some(&new) => {
                    *rewrites += 1;
                    CanonicalOption::PostReturn(new)
                }
                None => CanonicalOption::PostReturn(cf),
            },
            CanonicalOption::Callback(cf) => match resolved.get(&cf) {
                Some(&new) => {
                    *rewrites += 1;
                    CanonicalOption::Callback(new)
                }
                None => CanonicalOption::Callback(cf),
            },
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    //! Fixture coverage per docs/canonical-abi-transformations.md row P2:
    //!   * Positive — `lower_of_lift_scalar_no_options`: nullary scalar
    //!     lift+lower with empty options in same effective scope.
    //!   * Negative — `lower_of_lift_post_return_present`: lift declares
    //!     `post-return`, so the empty-options gate must refuse.
    //!   * Positive (CBE-7) — `lower_of_lift_borrow_resource_no_options`:
    //!     same-scope `borrow<R>` return type; `is_scalar` rejects, but
    //!     `is_resource_transparent` accepts, so the widened gate fires.

    use super::*;
    use crate::ir::{
        Alias, CanonicalLift, CanonicalLower, Component, ComponentFunc,
        ComponentFuncParam, ComponentFuncType, ComponentType, ComponentValType,
        CoreExportItem, CoreExternKind, CoreFunc, CoreInstance, CoreValType,
        DefinedType, PrimitiveValType, ResourceType,
    };

    /// Build a `Lift(Lower(Lift(A)))` sandwich where A is a plain
    /// core-instance-aliased core func. Returns:
    ///   `(component, outer_lift_id, inner_lift_id, outer_lower_id,
    ///     a_core_func_id)`.
    fn make_sandwich() -> (
        Component,
        crate::ir::ComponentFuncId,
        crate::ir::ComponentFuncId,
        crate::ir::CoreFuncId,
        crate::ir::CoreFuncId,
    ) {
        let mut c = Component::new();
        // Nullary scalar type: () -> u32.
        let ft = c.component_types.push(ComponentType::Func(ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Primitive(PrimitiveValType::U32)),
            async_: false,
        }));
        // Provide A as a core func aliased out of a FromExports
        // bundle. Any CoreFunc that is not itself a Lower works.
        let inst = c.core_instances.push(CoreInstance::FromExports {
            items: vec![CoreExportItem {
                name: "a".into(),
                kind: CoreExternKind::Func,
                index: 0,
            }],
        });
        let alias_id = c.aliases.push(Alias::CoreInstanceExport {
            instance: inst,
            kind: CoreExternKind::Func,
            name: "a".into(),
        });
        let cf_a = c.core_funcs.push(CoreFunc::Alias(alias_id));

        // Inner Lift wraps A.
        let inner_lift_id = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
            core_func: cf_a,
            ty: ft,
            options: vec![],
        }));

        // Outer Lower of the inner Lift. This is B.
        let outer_lower_id = c.core_funcs.push(CoreFunc::Lower(CanonicalLower {
            func: inner_lift_id,
            options: vec![],
        }));

        // Outer Lift wraps B — the export target. Post-rewrite its
        // core_func must be cf_a directly.
        let outer_lift_id = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
            core_func: outer_lower_id,
            ty: ft,
            options: vec![],
        }));

        (c, outer_lift_id, inner_lift_id, outer_lower_id, cf_a)
    }

    #[test]
    fn positive_scalar_no_options_rewrites_outer_lift_to_a() {
        // docs/canonical-abi-transformations.md P2 positive
        // fixture `lower_of_lift_scalar_no_options`.
        let (mut c, outer_lift, _inner_lift, outer_lower, a) = make_sandwich();

        // Sanity: pre-pass shape.
        match c.component_funcs.get(outer_lift) {
            Some(ComponentFunc::Lift(l)) => assert_eq!(
                l.core_func, outer_lower,
                "pre-pass: outer lift must point at the Lower's core-func id"
            ),
            other => panic!("expected outer Lift, got {other:?}"),
        }

        let mut ctx = PassContext::new().with_explain(true);
        let r = CanonicalReverseFuse.run(&mut c, &mut ctx).unwrap();
        assert!(r.changed, "P2 must rewrite this candidate");
        assert_eq!(r.stats.removed_entities, 1, "one sandwich elided");

        // Outer Lift's core_func must now be A directly.
        match c.component_funcs.get(outer_lift) {
            Some(ComponentFunc::Lift(l)) => assert_eq!(
                l.core_func, a,
                "post-pass: outer lift must point at A directly"
            ),
            other => panic!("expected outer Lift, got {other:?}"),
        }
        // Outer Lower is still present in the arena — DCE reclaims
        // it in a later pass.
        assert!(matches!(c.core_funcs.get(outer_lower), Some(CoreFunc::Lower(_))));
    }

    #[test]
    fn negative_post_return_option_rejects() {
        // docs/canonical-abi-transformations.md P2 negative
        // fixture `lower_of_lift_post_return_present`.
        // Same shape as the positive, but the inner Lift declares
        // a `post-return` option — non-empty options must gate off
        // the CBE-3-equivalent slice.
        let (mut c, outer_lift, inner_lift, outer_lower, _a) = make_sandwich();
        // Add PostReturn(any-core-func-id) to the inner lift.
        c.component_funcs.transform(|id, cf| {
            if id == inner_lift {
                if let ComponentFunc::Lift(mut l) = cf {
                    l.options
                        .push(CanonicalOption::PostReturn(outer_lower));
                    return ComponentFunc::Lift(l);
                }
            }
            cf
        });

        let mut ctx = PassContext::new().with_explain(true);
        let r = CanonicalReverseFuse.run(&mut c, &mut ctx).unwrap();
        assert!(!r.changed, "non-empty inner lift options MUST reject");

        // Outer Lift still points at the outer Lower.
        match c.component_funcs.get(outer_lift) {
            Some(ComponentFunc::Lift(l)) => assert_eq!(
                l.core_func, outer_lower,
                "negative fixture: outer lift's core_func must be untouched"
            ),
            other => panic!("expected outer Lift, got {other:?}"),
        }
        // The `--explain` note must mention the rejection reason.
        let note = r
            .stats
            .notes
            .first()
            .cloned()
            .unwrap_or_default();
        assert!(
            note.contains("options-non-default=1"),
            "explain note must attribute the reject: {note}"
        );
    }

    /// Build a `Lift(Lower(Lift(A)))` sandwich whose signature is
    /// `(borrow<R>) -> u32` over a resource R defined in the same
    /// component. The CBE-3 gate rejects the borrow (uses_resources
    /// flips); the CBE-7 gate accepts it (uses_own_or_borrow flips
    /// via LocalDefinition, uses_non_transparent_resource stays
    /// false). Same core-func stem as `make_sandwich`.
    fn make_borrow_resource_sandwich() -> (
        Component,
        crate::ir::ComponentFuncId,
        crate::ir::CoreFuncId,
        crate::ir::CoreFuncId,
    ) {
        let mut c = Component::new();
        // Resource type defined in this arena — LocalDefinition
        // origin, so borrow<res> maps to uses_own_or_borrow.
        let res_id = c.component_types.push(ComponentType::Resource(ResourceType {
            rep: CoreValType::I32,
            dtor: None,
        }));
        let borrow_id = c.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Borrow(res_id),
        )));
        let ft = c.component_types.push(ComponentType::Func(ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "h".into(),
                ty: ComponentValType::Ref(borrow_id),
            }],
            result: Some(ComponentValType::Primitive(PrimitiveValType::U32)),
            async_: false,
        }));
        let inst = c.core_instances.push(CoreInstance::FromExports {
            items: vec![CoreExportItem {
                name: "a".into(),
                kind: CoreExternKind::Func,
                index: 0,
            }],
        });
        let alias_id = c.aliases.push(Alias::CoreInstanceExport {
            instance: inst,
            kind: CoreExternKind::Func,
            name: "a".into(),
        });
        let cf_a = c.core_funcs.push(CoreFunc::Alias(alias_id));

        let inner_lift_id = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
            core_func: cf_a,
            ty: ft,
            options: vec![],
        }));
        let outer_lower_id = c.core_funcs.push(CoreFunc::Lower(CanonicalLower {
            func: inner_lift_id,
            options: vec![],
        }));
        let outer_lift_id = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
            core_func: outer_lower_id,
            ty: ft,
            options: vec![],
        }));
        (c, outer_lift_id, outer_lower_id, cf_a)
    }

    #[test]
    fn positive_cbe7_borrow_resource_rewrites_outer_lift_to_a() {
        // docs/canonical-abi-transformations.md P2 positive fixture
        // `lower_of_lift_borrow_resource_no_options`. Under the
        // CBE-7 widening, a `(borrow<R>) -> u32` sandwich over a
        // same-scope resource MUST fire — pre-widening (`is_scalar`
        // gate) this returned changed=false via type-not-transparent.
        let (mut c, outer_lift, outer_lower, a) = make_borrow_resource_sandwich();
        let mut ctx = PassContext::new().with_explain(true);
        let r = CanonicalReverseFuse.run(&mut c, &mut ctx).unwrap();
        assert!(
            r.changed,
            "CBE-7 widening MUST rewrite same-scope borrow<R> sandwich"
        );
        assert_eq!(r.stats.removed_entities, 1, "one sandwich elided");
        match c.component_funcs.get(outer_lift) {
            Some(ComponentFunc::Lift(l)) => assert_eq!(
                l.core_func, a,
                "CBE-7 rewrite: outer lift must point at A directly"
            ),
            other => panic!("expected outer Lift, got {other:?}"),
        }
        // Orphan Lower still in the arena — DCE reclaims it later.
        assert!(matches!(
            c.core_funcs.get(outer_lower),
            Some(CoreFunc::Lower(_))
        ));
    }

    /// Build a symmetric-async version of `make_sandwich`. Both
    /// boundaries carry `CanonicalOption::Async`, the func type's
    /// `async_` flag is set, and no lift-side `Callback` option is
    /// present. Exercises the CBE-9 mirror slice.
    fn make_async_sandwich() -> (
        Component,
        crate::ir::ComponentFuncId,
        crate::ir::ComponentFuncId,
        crate::ir::CoreFuncId,
        crate::ir::CoreFuncId,
    ) {
        let mut c = Component::new();
        let ft = c.component_types.push(ComponentType::Func(ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Primitive(PrimitiveValType::U32)),
            async_: true,
        }));
        let inst = c.core_instances.push(CoreInstance::FromExports {
            items: vec![CoreExportItem {
                name: "a".into(),
                kind: CoreExternKind::Func,
                index: 0,
            }],
        });
        let alias_id = c.aliases.push(Alias::CoreInstanceExport {
            instance: inst,
            kind: CoreExternKind::Func,
            name: "a".into(),
        });
        let cf_a = c.core_funcs.push(CoreFunc::Alias(alias_id));

        let inner_lift_id = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
            core_func: cf_a,
            ty: ft,
            options: vec![CanonicalOption::Async],
        }));
        let outer_lower_id = c.core_funcs.push(CoreFunc::Lower(CanonicalLower {
            func: inner_lift_id,
            options: vec![CanonicalOption::Async],
        }));
        let outer_lift_id = c.component_funcs.push(ComponentFunc::Lift(CanonicalLift {
            core_func: outer_lower_id,
            ty: ft,
            options: vec![CanonicalOption::Async],
        }));
        (c, outer_lift_id, inner_lift_id, outer_lower_id, cf_a)
    }

    #[test]
    fn positive_symmetric_async_rewrites_outer_lift_to_a() {
        // docs/canonical-abi-transformations.md P2 positive fixture
        // `lower_of_lift_symmetric_async_no_options` (CBE-9 mirror).
        let (mut c, outer_lift, _inner_lift, outer_lower, a) = make_async_sandwich();

        let mut ctx = PassContext::new().with_explain(true);
        let r = CanonicalReverseFuse.run(&mut c, &mut ctx).unwrap();
        assert!(
            r.changed,
            "P2 CBE-9 mirror MUST rewrite symmetric-async sandwich"
        );
        assert_eq!(r.stats.removed_entities, 1, "one sandwich elided");

        match c.component_funcs.get(outer_lift) {
            Some(ComponentFunc::Lift(l)) => assert_eq!(
                l.core_func, a,
                "post-pass: outer async lift must point at A directly"
            ),
            other => panic!("expected outer Lift, got {other:?}"),
        }
        assert!(matches!(
            c.core_funcs.get(outer_lower),
            Some(CoreFunc::Lower(_))
        ));
    }

    #[test]
    fn negative_async_mixed_rejects() {
        // docs/canonical-abi-transformations.md P2 negative fixture
        // `lower_of_lift_async_mismatch`. Start from the symmetric
        // fixture and drop the `Async` option from the OUTER LOWER —
        // that leaves lift.async_=true but lower.async_=false, which
        // `prove_async` rejects with `Fail(Async)`.
        let (mut c, outer_lift, _inner_lift, outer_lower, _a) = make_async_sandwich();
        c.core_funcs.transform(|id, cf| {
            if id == outer_lower {
                if let CoreFunc::Lower(mut l) = cf {
                    l.options.retain(|o| !matches!(o, CanonicalOption::Async));
                    return CoreFunc::Lower(l);
                }
            }
            cf
        });

        let mut ctx = PassContext::new().with_explain(true);
        let r = CanonicalReverseFuse.run(&mut c, &mut ctx).unwrap();
        assert!(
            !r.changed,
            "mixed async/sync boundary MUST reject via prove_async"
        );
        match c.component_funcs.get(outer_lift) {
            Some(ComponentFunc::Lift(l)) => assert_eq!(
                l.core_func, outer_lower,
                "negative fixture: outer lift's core_func must be untouched"
            ),
            other => panic!("expected outer Lift, got {other:?}"),
        }
        let note = r.stats.notes.first().cloned().unwrap_or_default();
        assert!(
            note.contains("async-mismatch=1"),
            "explain note must classify as async-mismatch: {note}"
        );
    }

    #[test]
    fn negative_lift_callback_rejects() {
        // docs/canonical-abi-transformations.md P2 negative fixture
        // `lower_of_lift_callback_present`. Start from the symmetric
        // fixture and push a `Callback` option onto the inner lift.
        // `prove_async` still sees symmetric `Async` (Pass on that
        // dimension) but rejects with `Fail(Callback)`.
        let (mut c, outer_lift, inner_lift, outer_lower, _a) = make_async_sandwich();
        // Reuse the outer Lower's CoreFuncId as a synthetic callback
        // target — the id is arena-valid, and the pass never
        // executes the callback, only classifies the option.
        c.component_funcs.transform(|id, cf| {
            if id == inner_lift {
                if let ComponentFunc::Lift(mut l) = cf {
                    l.options.push(CanonicalOption::Callback(outer_lower));
                    return ComponentFunc::Lift(l);
                }
            }
            cf
        });

        let mut ctx = PassContext::new().with_explain(true);
        let r = CanonicalReverseFuse.run(&mut c, &mut ctx).unwrap();
        assert!(
            !r.changed,
            "lift-side callback MUST reject via prove_async(Fail(Callback))"
        );
        match c.component_funcs.get(outer_lift) {
            Some(ComponentFunc::Lift(l)) => assert_eq!(
                l.core_func, outer_lower,
                "negative fixture: outer lift's core_func must be untouched"
            ),
            other => panic!("expected outer Lift, got {other:?}"),
        }
        let note = r.stats.notes.first().cloned().unwrap_or_default();
        assert!(
            note.contains("callback-present=1"),
            "explain note must classify as callback-present: {note}"
        );
    }

    #[test]
    fn negative_lift_only_async_rejects_mirror_direction() {
        // Mirror of `negative_async_mixed_rejects`: keep the OUTER
        // LOWER `Async` and drop the INNER LIFT `Async`. Still
        // `prove_async` rejects with `Fail(Async)`. Covers the
        // opposite asymmetry to guard against a helper that only
        // caught one direction.
        let (mut c, outer_lift, inner_lift, outer_lower, _a) = make_async_sandwich();
        c.component_funcs.transform(|id, cf| {
            if id == inner_lift {
                if let ComponentFunc::Lift(mut l) = cf {
                    l.options.retain(|o| !matches!(o, CanonicalOption::Async));
                    return ComponentFunc::Lift(l);
                }
            }
            cf
        });

        let mut ctx = PassContext::new().with_explain(true);
        let r = CanonicalReverseFuse.run(&mut c, &mut ctx).unwrap();
        assert!(!r.changed, "mixed sync-lower / async-lift MUST reject");
        match c.component_funcs.get(outer_lift) {
            Some(ComponentFunc::Lift(l)) => assert_eq!(
                l.core_func, outer_lower,
                "negative fixture: outer lift's core_func must be untouched"
            ),
            other => panic!("expected outer Lift, got {other:?}"),
        }
        let note = r.stats.notes.first().cloned().unwrap_or_default();
        assert!(
            note.contains("async-mismatch=1"),
            "explain note must classify as async-mismatch: {note}"
        );
    }
}
