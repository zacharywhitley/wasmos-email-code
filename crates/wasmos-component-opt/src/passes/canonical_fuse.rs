//! Canonical-ABI identity-adapter fusion (§53).
//!
//! Purpose:      recognize and eliminate the `lift(lower(f))` pattern
//!               where both boundaries carry no canonical options —
//!               that is, both sides use the default UTF-8 encoding
//!               with no memory/realloc/post-return dependencies.
//! Safety:       SAFE for the constrained precondition set below.
//!               The general canonical-boundary rewrite is aggressive
//!               (§53) and lands as separate passes with their own
//!               proofs; this pass is deliberately conservative.
//!
//! Preconditions:
//!               - The outer `ComponentFunc` is a `Lift` whose
//!                 `core_func` points at a `CoreFunc::Lower(l)`.
//!               - `l.options.is_empty()` and the outer lift's
//!                 `options.is_empty()` — i.e. neither boundary
//!                 crosses an encoding shift, allocates memory, or
//!                 depends on post-return / callback funcs.
//!               - `l.func` (the inner component function) has a
//!                 component-function type structurally equal to the
//!                 outer lift's `ty`.
//!               - No cycles (the substitution would loop otherwise).
//!
//! Transformation:
//!               - Substitute every reference to the outer component
//!                 function with `l.func`.
//!               - Let DCE clean up the now-orphan Lift + Lower.
//! Preserves:    caller-visible signature (types match), semantics
//!               (no options → identity ABI), and every reachable
//!               user of the outer function.

use std::collections::HashMap;

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{
    Component, ComponentExportTarget, ComponentFunc, ComponentFuncId, ComponentType, CoreFunc,
};

pub struct FuseIdentityAdapters;

impl Pass for FuseIdentityAdapters {
    fn name(&self) -> &'static str {
        "canonical-fuse-identity"
    }
    fn description(&self) -> &'static str {
        "Fuse `lift(lower(f))` identity adapters when neither boundary carries options (§53)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        // Identify candidate outer lifts.
        let mut redirect: HashMap<ComponentFuncId, ComponentFuncId> = HashMap::new();
        for (outer_id, outer_cf) in c.component_funcs.iter() {
            let ComponentFunc::Lift(outer_lift) = outer_cf else {
                continue;
            };
            if !outer_lift.options.is_empty() {
                continue;
            }
            let Some(CoreFunc::Lower(inner_lower)) = c.core_funcs.get(outer_lift.core_func) else {
                continue;
            };
            if !inner_lower.options.is_empty() {
                continue;
            }
            let inner_func = inner_lower.func;
            if inner_func == outer_id {
                continue; // self-loop protection
            }
            // Types must match structurally. Since Component Model
            // function-type identity is structural, we compare directly.
            let outer_ty = c.component_types.get(outer_lift.ty);
            let inner_ty = inner_component_func_type(c, inner_func);
            if !type_matches(outer_ty, inner_ty) {
                continue;
            }
            redirect.insert(outer_id, inner_func);
        }

        // Resolve transitive redirects (rare, but defensive).
        let mut resolved: HashMap<ComponentFuncId, ComponentFuncId> = HashMap::new();
        for (from, to) in &redirect {
            let mut cur = *to;
            let mut hops = 0;
            while let Some(next) = redirect.get(&cur) {
                if *next == cur || hops > 32 {
                    break;
                }
                cur = *next;
                hops += 1;
            }
            resolved.insert(*from, cur);
        }
        if resolved.is_empty() {
            return Ok(PassResult::unchanged());
        }

        // Rewrite every reference to a redirected outer func.
        // Exports.
        for (_id, e) in c.exports.iter_mut() {
            // Only Func exports carry a component-func ID we can
            // redirect. Raw exports name external index-space
            // entries and are not affected by canonical fusion.
            if let ComponentExportTarget::Func(cf) = &mut e.target {
                if let Some(new) = resolved.get(cf) {
                    *cf = *new;
                }
            }
        }
        // Lowers reference component funcs.
        c.core_funcs.transform(|_, cf| match cf {
            CoreFunc::Lower(mut l) => {
                if let Some(new) = resolved.get(&l.func) {
                    l.func = *new;
                }
                CoreFunc::Lower(l)
            }
            other => other,
        });
        // Component funcs themselves (if a Lift's `core_func` is a
        // Lower we already collapsed, the compact-remap chain has
        // handled that via the Lower rewrite above — nothing
        // additional needed here).

        let count = resolved.len();
        let notes = if ctx.explain {
            let mut n = Vec::new();
            n.push(format!(
                "fused {count} lift(lower(f)) identity adapter(s); \
                 DCE will now remove the intermediate boundary"
            ));
            n
        } else {
            Vec::new()
        };
        Ok(PassResult::changed(PassStats {
            removed_entities: 0,
            notes,
        }))
    }
}

fn inner_component_func_type(
    c: &Component,
    inner: ComponentFuncId,
) -> Option<&crate::ir::ComponentType> {
    match c.component_funcs.get(inner)? {
        ComponentFunc::Lift(l) => c.component_types.get(l.ty),
        ComponentFunc::Import(iid) => match &c.imports.get(*iid)?.type_ref {
            crate::ir::ComponentTypeRef::Func(ty) => c.component_types.get(*ty),
            _ => None,
        },
        // Alias-sourced funcs point at an outer scope's or an
        // instance-export's typed slot; we don't model that
        // typed target at the IR level here, so canonical-fuse
        // conservatively skips them.
        ComponentFunc::Alias(_) => None,
    }
}

fn type_matches(a: Option<&ComponentType>, b: Option<&ComponentType>) -> bool {
    match (a, b) {
        (Some(ComponentType::Func(x)), Some(ComponentType::Func(y))) => x == y,
        _ => false,
    }
}
