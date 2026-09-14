//! Canonical reverse-fuse — §53 P2 CBE-7-equivalent slice:
//! `lower(lift(A)) => A`.
//!
//! Purpose:      recognize and eliminate the `lower(lift(A))` pattern
//!               where both boundaries carry no canonical options and
//!               the wrapped signature falls inside CBE-7's resource-
//!               transparent domain — sync signatures whose value-
//!               space use is either non-resource-shaped OR a same-
//!               scope `own<R>` / `borrow<R>` handle whose transfer
//!               through the sandwich is identity. Mirror of §53 P1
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
//!               carries the substrate on both orientations. Wired
//!               into the default `-O2` pipeline.
//!
//! Preconditions the pass verifies before rewriting a candidate:
//!               - The outer `CoreFunc` is a `Lower(l)` whose `l.func`
//!                 points at a `ComponentFunc::Lift(inner)`.
//!               - `l.options.is_empty()` AND `inner.options.is_empty()`
//!                 — the CBE-3-equivalent options domain. Any option
//!                 (encoding, memory, realloc, post-return, callback,
//!                 async, gc) fails this gate. That subsumes the
//!                 P2 negative-fixture set for options-shaped rejects
//!                 (StringEncodingMismatch, CanonicalMemoryMismatch,
//!                 ReallocMismatch, PostReturn, Callback, Async, and
//!                 spec-illegal-mixed configurations).
//!               - The lift's component-function type resolves inside
//!                 the outer arena AND satisfies
//!                 `CanonicalRequirements::is_resource_transparent`,
//!                 which is `!uses_non_transparent_resource &&
//!                 !uses_async_values`. That predicate still rejects
//!                 first-class func handles, direct `Resource(_)`-
//!                 typed values, opaque / unresolved refs, streams,
//!                 futures, and any async value; it accepts same-
//!                 scope `own<R>` / `borrow<R>` handles because the
//!                 resource walker in `canonical::requirements`
//!                 classifies those (LocalDefinition / Imported /
//!                 SameScopeAlias origins) as `uses_own_or_borrow`
//!                 rather than `uses_non_transparent_resource`.
//!                 Cross-instance / opaque handle origins flip
//!                 `uses_non_transparent_resource` and are refused.
//!                 Since the P2 candidate walker resolves `inner_
//!                 lift.ty` in the outer arena by construction, any
//!                 accepted signature is inherently same-scope —
//!                 there is no cross-arena escape hatch on the P2
//!                 side of the substrate.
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
//! plan (CBE-4/5/9 mirrors still open) and the §30 differential-
//! runtime warrant that gates promotion to `PassSafety::Safe`.

use anyhow::Result;
use std::collections::HashMap;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::canonical::compute_requirements;
use crate::ir::{
    CanonicalOption, Component, ComponentFunc, ComponentType, CoreFunc, CoreFuncId,
};

pub struct CanonicalReverseFuse;

impl Pass for CanonicalReverseFuse {
    fn name(&self) -> &'static str {
        "canonical-reverse-fuse"
    }
    fn description(&self) -> &'static str {
        "Elide `lower(lift(A)) => A` on the CBE-7-equivalent resource-transparent / empty-options slice (§53 P2)."
    }
    fn safety(&self) -> PassSafety {
        // §30 differential-runtime warrants landed 2026-09-13.
        // Scalar slice: `tests/canonical_elision_differential.rs::
        // p2_scalar_sandwich_differential_wasmtime`. CBE-7
        // widening: pipeline-coverage warrant
        // `p2_cbe7_borrow_resource_sandwich_optimizes_cleanly`.
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        // ---- Candidate detection: mirror of canonical-fuse-identity ----
        let mut redirect: HashMap<CoreFuncId, CoreFuncId> = HashMap::new();
        let mut n_lowers = 0usize;
        let mut r_options_lower = 0usize;
        let mut r_source_not_lift = 0usize;
        let mut r_options_lift = 0usize;
        let mut r_self_loop = 0usize;
        let mut r_type_lookup = 0usize;
        // Renamed 2026-09-13 alongside CBE-7 widening: the gate is
        // now `is_resource_transparent` rather than `is_scalar`, so
        // the label reflects the widened domain in `--explain` output.
        let mut r_type_not_transparent = 0usize;
        let mut r_reentrant_chain = 0usize;

        for (outer_id, cf) in c.core_funcs.iter() {
            let CoreFunc::Lower(outer_lower) = cf else {
                continue;
            };
            n_lowers += 1;
            if !outer_lower.options.is_empty() {
                r_options_lower += 1;
                continue;
            }
            let Some(ComponentFunc::Lift(inner_lift)) =
                c.component_funcs.get(outer_lower.func)
            else {
                r_source_not_lift += 1;
                continue;
            };
            if !inner_lift.options.is_empty() {
                r_options_lift += 1;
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
            // CBE-7-equivalent signature gate. `is_resource_transparent`
            // is `!uses_non_transparent_resource && !uses_async_values`.
            // The empty-options gate above keeps memory-based
            // dimensions (strings, lists, realloc-shaped composites)
            // spec-illegal here, so the predicate's practical effect
            // is: scalars pass (was covered before), same-scope
            // `own<R>` / `borrow<R>` handles pass (new under CBE-7),
            // and every other resource / async use rejects.
            // Same-scope is enforced implicitly — `inner_lift.ty`
            // resolves in the outer arena so the resource-origin
            // classifier can only mint `uses_own_or_borrow` when
            // the target sits in the same arena.
            let Some(ComponentType::Func(lift_ty)) =
                c.component_types.get(inner_lift.ty)
            else {
                r_type_lookup += 1;
                continue;
            };
            let req = compute_requirements(lift_ty, c);
            if !req.is_resource_transparent() {
                r_type_not_transparent += 1;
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
                     rejected: options-on-lower={r_options_lower} \
                     source-not-lift={r_source_not_lift} \
                     options-on-lift={r_options_lift} \
                     self-loop={r_self_loop} \
                     reentrant-chain={r_reentrant_chain} \
                     type-lookup={r_type_lookup} \
                     type-not-transparent={r_type_not_transparent}"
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
            note.contains("options-on-lift=1"),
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
}
