//! Candidate detection. Design §9 + §10.
//!
//! Walk backward from every `ComponentFunc::Lift` through the
//! whitelisted identity-preserving plumbing (`CoreFunc::Alias` +
//! `CoreInstance::FromExports`) looking for the `CoreFunc::Lower`
//! that produced the same core-func lineage. Every hit becomes a
//! `BoundaryCandidate`. No proof yet — that's the next stage.

use std::collections::HashMap;

use crate::ir::{
    Alias, Component, ComponentFunc, ComponentFuncId, CoreExternKind, CoreFunc, CoreFuncId,
    CoreInstance,
};

/// One node in the core-level plumbing path between a lower and a
/// lift. Purely descriptive — used for the analysis CLI output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorePathNode {
    /// A `CoreFunc::Alias` producing a fresh core-func id from a
    /// core instance export.
    Alias { core_func: CoreFuncId, name: String },
    /// A `CoreInstance::FromExports` item — an instance was built by
    /// bundling this specific core func under `name`.
    InstanceItem { core_func: CoreFuncId, name: String },
}

/// A boundary pair the analyzer thinks might be redundant. The
/// verdict itself lives on `BoundaryElisionProof` — this struct is
/// purely structural.
#[derive(Debug, Clone)]
pub struct BoundaryCandidate {
    pub lift_owner: ComponentFuncId,
    pub lift_core_func: CoreFuncId,
    pub lower_owner: CoreFuncId,
    pub lower_source_func: ComponentFuncId,
    pub result_func: ComponentFuncId,
    pub core_path: Vec<CorePathNode>,
}

/// Enumerate every boundary pair reachable by walking backward
/// through structural forwarding only. A path that crosses anything
/// unrecognized (a non-`FromExports` core instance, a canonical
/// intrinsic, an unknown alias target, …) is silently dropped: the
/// analysis catches false negatives, never fabricates candidates.
pub fn find_boundary_candidates(c: &Component) -> Vec<BoundaryCandidate> {
    let core_func_binary: HashMap<u32, CoreFuncId> = c
        .core_funcs
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (i as u32, id))
        .collect();

    let mut out = Vec::new();
    for (cf_id, cf) in c.component_funcs.iter() {
        let ComponentFunc::Lift(lift) = cf else {
            continue;
        };
        let mut path = Vec::new();
        let Some((lower_owner, lower_source)) =
            trace_back(c, lift.core_func, &core_func_binary, &mut path)
        else {
            continue;
        };
        out.push(BoundaryCandidate {
            lift_owner: cf_id,
            lift_core_func: lift.core_func,
            lower_owner,
            lower_source_func: lower_source,
            result_func: cf_id,
            core_path: path,
        });
    }
    out
}

/// Follow `start` back through recognized identity plumbing. Returns
/// the `(lower CoreFuncId, source ComponentFuncId)` on success, or
/// `None` if the chain hits a non-identity construct at any step.
fn trace_back(
    c: &Component,
    start: CoreFuncId,
    core_func_binary: &HashMap<u32, CoreFuncId>,
    path: &mut Vec<CorePathNode>,
) -> Option<(CoreFuncId, ComponentFuncId)> {
    // Bounded loop — a chain of aliases and instance items should
    // never exceed the arena size, but cap defensively.
    let cap = c.core_funcs.len() + c.aliases.len() + c.core_instances.len() + 16;
    let mut cur = start;
    for _ in 0..cap {
        let entry = c.core_funcs.get(cur)?;
        match entry {
            CoreFunc::Lower(l) => return Some((cur, l.func)),
            CoreFunc::Alias(alias_id) => {
                let alias = c.aliases.get(*alias_id)?;
                let (instance, name) = match alias {
                    Alias::CoreInstanceExport {
                        instance,
                        kind: CoreExternKind::Func,
                        name,
                    } => (*instance, name.clone()),
                    // Non-func core aliases and component-level or
                    // outer aliases can't sit between a func-typed
                    // lower and lift, so bail.
                    _ => return None,
                };
                path.push(CorePathNode::Alias {
                    core_func: cur,
                    name: name.clone(),
                });
                let inst = c.core_instances.get(instance)?;
                let items = match inst {
                    CoreInstance::FromExports { items } => items,
                    // A `CoreInstance::Instantiate` binds args to a
                    // core module whose exports are inside opaque
                    // bytes — we can't structurally know which
                    // arg-func corresponds to `name` there.
                    CoreInstance::Instantiate { .. } => return None,
                };
                let item = items
                    .iter()
                    .find(|it| it.name == name && it.kind == CoreExternKind::Func)?;
                let next_id = *core_func_binary.get(&item.index)?;
                path.push(CorePathNode::InstanceItem {
                    core_func: next_id,
                    name: name.clone(),
                });
                cur = next_id;
            }
            // Resource ops / canonical intrinsics are executable —
            // they're not identity plumbing.
            CoreFunc::ResourceNew(_)
            | CoreFunc::ResourceDrop(_)
            | CoreFunc::ResourceRep(_)
            | CoreFunc::Canonical(_) => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::Component;

    #[test]
    fn empty_component_has_no_candidates() {
        let c = Component::new();
        assert!(find_boundary_candidates(&c).is_empty());
    }
}
