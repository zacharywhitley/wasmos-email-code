//! Canonical reverse-fuse — §53 P2 scalar slice: `lower(lift(A)) => A`.
//!
//! Purpose:      recognize and eliminate the `lower(lift(A))` pattern
//!               where both boundaries carry no canonical options and
//!               the wrapped signature is purely scalar (no memory,
//!               no strings, no lists, no resources, no async). The
//!               mirror of §53 P1 (`lift(lower(F)) => F`), which lands
//!               as `canonical-boundary-elision` + `canonical-fuse-
//!               identity`. See `docs/canonical-abi-transformations.md`
//!               row P2 for the soundness sketch this pass discharges.
//! Safety:       EXPERIMENTAL. Landing gate follows the CBE precedent:
//!               §30 differential runtime testing has not yet stood up
//!               a P2-shaped fixture in Wasmtime, and same-scope
//!               reachability of `A` at the outer core-func space is
//!               assumed rather than proven. Callers opt in explicitly
//!               via `--passes canonical-reverse-fuse`; the -O2 default
//!               pipeline is untouched.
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
//!                 the outer arena and is scalar-only per
//!                 `CanonicalRequirements::is_scalar` — that rejects
//!                 strings, lists, memory-based composites, resources
//!                 (own/borrow/direct), async values (streams/futures),
//!                 and any type shape we cannot prove transparent.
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
//!               force B and A to canonicalize to the same core type),
//!               and every reachable user of the outer core func.
//!
//! See `docs/canonical-abi-transformations.md` row P2 for the widening
//! plan (CBE-4/5/7/9 mirrors) and the §30 differential-runtime warrant
//! that gates promotion to `PassSafety::Safe`.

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
        "Elide `lower(lift(A)) => A` on the CBE-3-equivalent scalar/empty-options slice (§53 P2)."
    }
    fn safety(&self) -> PassSafety {
        // P2's §30 differential-runtime gate has not been stood up
        // (see docs/canonical-abi-transformations.md row P2, "Where
        // the pass would sit"). Promotion to Safe follows the CBE
        // precedent — a runtime warrant closes the gate.
        PassSafety::Experimental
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
        let mut r_type_not_scalar = 0usize;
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
            // Scalar-only signature gate.
            let Some(ComponentType::Func(lift_ty)) =
                c.component_types.get(inner_lift.ty)
            else {
                r_type_lookup += 1;
                continue;
            };
            let req = compute_requirements(lift_ty, c);
            if !req.is_scalar() {
                r_type_not_scalar += 1;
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
                     type-not-scalar={r_type_not_scalar}"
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

    use super::*;
    use crate::ir::{
        Alias, CanonicalLift, CanonicalLower, Component, ComponentFunc,
        ComponentFuncType, ComponentType, ComponentValType, CoreExportItem,
        CoreExternKind, CoreFunc, CoreInstance, PrimitiveValType,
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
}
