//! Canonical boundary elision — CBE-3, CBE-4, and CBE-5.
//!
//! For every `lift(lower(F))` sandwich that (a) proves elidable
//! per §12–§19 and (b) falls inside the configured semantic
//! domain, redirect every use of the outer lift's result
//! component func back to the lower's source. The now-unreachable
//! lift/lower/plumbing entities are left to DCE.
//!
//! Milestone gate: `Milestone::Cbe3` (scalar only) is the default,
//! matching design §40's ordering — earlier milestones stay
//! safe while later ones prove out. `Milestone::Cbe4` widens to
//! flat composites (record/tuple/option/result/variant/flags/
//! enum), `Milestone::Cbe5` widens further to strings/lists/
//! large composites gated on canonical-options compatibility.
//!
//! Safety: `PassSafety::Safe` as of 2026-09-13 — the pass is
//! wired into `pipeline_for(OptLevel::O2)` at the CBE-5
//! milestone. §30's differential-runtime-testing gate closed
//! with `tests/canonical_elision_differential.rs::nested_
//! component_sandwich_optimized_runs_correctly` +
//! `nested_component_sandwich_with_param_optimized_runs_
//! correctly`, which stand up the optimized component inside
//! Wasmtime and verify observable behavior matches the ground-
//! truth constant baked into the inner core module. Barriers
//! stay granular in the proof output so telemetry can classify
//! rejections precisely.

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use std::collections::BTreeMap;

use crate::canonical::proof::{
    func_type_carries_named_ref, is_async_symmetric_domain, is_flat_composite_domain,
    is_memory_based_domain, is_resource_transparent_domain, is_scalar_domain,
    resolve_func_type, FuncTypeResolution,
};
use crate::canonical::{
    ElisionBarrier, ElisionVerdict, find_boundary_candidates, prove_elidable,
};
use crate::ir::{
    Component, ComponentExportTarget, ComponentFunc, ComponentFuncId, ComponentInstance,
    ComponentInstanceItemRef, ComponentType, CoreFunc,
};

/// Which of the design's semantic-domain milestones the pass
/// accepts. CBE-3 is the safest and default. Later milestones
/// widen the accepted type-space progressively — see the
/// `is_*_domain` predicates for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Milestone {
    Cbe3,
    Cbe4,
    Cbe5,
    /// CBE-7: adds `own<T>` / `borrow<T>` transparent handles on
    /// top of CBE-5's memory-based types.
    Cbe7,
    /// CBE-9: adds symmetric-async signatures. `prove_async`
    /// verifies both sides are async and lift has no callback.
    Cbe9,
}

impl Default for Milestone {
    fn default() -> Self {
        Milestone::Cbe3
    }
}

#[derive(Default)]
pub struct CanonicalBoundaryElision {
    pub milestone: Milestone,
}

impl CanonicalBoundaryElision {
    pub fn new(milestone: Milestone) -> Self {
        Self { milestone }
    }

    fn candidate_in_domain(
        &self,
        cand: &crate::canonical::BoundaryCandidate,
        c: &Component,
    ) -> bool {
        match self.milestone {
            Milestone::Cbe3 => is_scalar_domain(cand, c),
            Milestone::Cbe4 => is_flat_composite_domain(cand, c),
            Milestone::Cbe5 => is_memory_based_domain(cand, c),
            Milestone::Cbe7 => is_resource_transparent_domain(cand, c),
            Milestone::Cbe9 => is_async_symmetric_domain(cand, c),
        }
    }
}

impl Pass for CanonicalBoundaryElision {
    fn name(&self) -> &'static str {
        "canonical-boundary-elision"
    }
    fn description(&self) -> &'static str {
        "Elide `lift(lower(F)) => F` for the CBE-3/4/5/7/9 semantic domains (design §40)."
    }
    fn safety(&self) -> PassSafety {
        // Promoted 2026-09-13. §30's differential-runtime-
        // testing gate closed via the two-instance nested-
        // component fixtures in
        // `tests/canonical_elision_differential.rs`, which
        // instantiate the OPTIMIZED component in Wasmtime and
        // verify observable output against a known-constant
        // ground truth baked into the inner core module. That
        // covers both nullary and parameter-marshaling
        // signatures across the CBE-3 milestone. CBE-4/5
        // ride on the same proof machinery; the pass is `Safe`
        // for every milestone the domain gate accepts.
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        let candidates = find_boundary_candidates(c);
        if candidates.is_empty() {
            return Ok(PassResult::unchanged());
        }
        let mut redirects: Vec<(ComponentFuncId, ComponentFuncId)> = Vec::new();
        // Cross-arena named-ref candidates get a planned re-projection
        // applied AFTER the redirect table is built. See
        // `plan_reprojection` + `apply_reprojection`.
        let mut reprojections: Vec<ReprojectionPlan> = Vec::new();
        let mut in_domain_rejected = 0usize;
        let mut out_of_domain = 0usize;
        // §29 statistics rollup — how many candidates each barrier
        // knocked out. Sorted (BTreeMap) so the note order is
        // deterministic across runs.
        let mut barrier_counts: BTreeMap<String, usize> = BTreeMap::new();
        // §28 per-candidate explanations. Populated when the caller
        // requests `--explain`.
        let mut elide_explanations: Vec<String> = Vec::new();
        let mut reject_explanations: Vec<String> = Vec::new();
        for (idx, cand) in candidates.iter().enumerate() {
            let proof = prove_elidable(cand, c);
            match &proof.verdict {
                ElisionVerdict::Rejected(bs) => {
                    for b in bs {
                        *barrier_counts.entry(b.to_string()).or_insert(0) += 1;
                    }
                    in_domain_rejected += 1;
                    if ctx.explain {
                        reject_explanations
                            .push(format_reject_row(idx, cand, bs));
                    }
                    continue;
                }
                ElisionVerdict::Elidable => {}
            }
            if !self.candidate_in_domain(cand, c) {
                out_of_domain += 1;
                if ctx.explain {
                    reject_explanations.push(format!(
                        "CB{idx}: out-of-domain for milestone {:?} — proof passed but signature outside gate",
                        self.milestone
                    ));
                }
                continue;
            }
            // Cross-arena named-ref rewrite: retargeting the outer
            // export at an inner-arena-typed alias leaks the inner
            // arena's nominal type identities. wasmparser rejects
            // "func not valid to be used as export" unless the
            // outer alias-and-ascribes the referenced type via the
            // wit-component recipe (see
            // `docs/canonical-boundary-elision.md` §CBE-4). The pass
            // tries to plan that re-projection; when planning fails
            // (unsupported shape) the candidate is refused with
            // `ComponentDomainMismatch` — the safety fallback.
            // All-primitive cross-arena signatures skip both.
            let mut needs_reprojection = false;
            if let Some(ComponentFunc::Lift(l)) = c.component_funcs.get(cand.lift_owner) {
                if let Some(ComponentType::Func(lift_ty)) = c.component_types.get(l.ty) {
                    let src_is_cross_arena = matches!(
                        resolve_func_type(cand.lower_source_func, c),
                        FuncTypeResolution::Resolved { arena: Some(_), .. },
                    );
                    if src_is_cross_arena && func_type_carries_named_ref(lift_ty) {
                        needs_reprojection = true;
                    }
                }
            }
            if needs_reprojection {
                match plan_reprojection(cand, c, idx) {
                    Some(plan) => {
                        reprojections.push(plan);
                    }
                    None => {
                        *barrier_counts
                            .entry(ElisionBarrier::ComponentDomainMismatch.to_string())
                            .or_insert(0) += 1;
                        in_domain_rejected += 1;
                        if ctx.explain {
                            reject_explanations.push(format!(
                                "CB{idx}: cross-arena named-ref rewrite refused — no \
                                 re-projection plan available for this shape"
                            ));
                        }
                        continue;
                    }
                }
            }
            // No self-redirect (identity is meaningless).
            if cand.result_func == cand.lower_source_func {
                continue;
            }
            // CBE-7 Tier 4b: defensive invariant checks. Every
            // accepted candidate's core path MUST be pure
            // plumbing (only `CorePathNode::{Alias,InstanceItem}`
            // variants) so the sandwich has no observable
            // resource-table effect between lift and lower.
            // `CorePathNode`'s enum shape already excludes
            // computation variants; this assertion catches a
            // future extension of the enum that would silently
            // break CBE-7's resource-table-effect guarantee.
            // Design doc §CBE-7 Tier 4 documents the mapping.
            debug_assert!(
                cand.core_path.iter().all(|n| matches!(
                    n,
                    crate::canonical::CorePathNode::Alias { .. }
                        | crate::canonical::CorePathNode::InstanceItem { .. }
                )),
                "CBE-7 safety invariant: core path must be pure plumbing; \
                 got {:?}",
                cand.core_path
            );
            if ctx.explain {
                elide_explanations.push(format_elide_row(idx, cand));
            }
            redirects.push((cand.result_func, cand.lower_source_func));
        }
        if redirects.is_empty() {
            // Still return a `changed = false` result, but stash the
            // explain / barrier notes so callers with `--explain` can
            // see what happened.
            if ctx.explain {
                let mut stats = PassStats::default();
                stats.notes.push(format!(
                    "canonical-boundary-elision: {} candidate(s) — 0 elided, {} rejected, {} out-of-domain",
                    candidates.len(),
                    in_domain_rejected,
                    out_of_domain,
                ));
                if !barrier_counts.is_empty() {
                    stats.notes.push(render_barrier_table(&barrier_counts));
                }
                for r in reject_explanations {
                    stats.notes.push(r);
                }
                return Ok(PassResult {
                    changed: false,
                    stats,
                });
            }
            return Ok(PassResult::unchanged());
        }

        // Chase transitive redirects so `A -> B -> C` collapses to
        // `A -> C` in one pass. The domain is small; iterate to a
        // fixed point with a defensive cap.
        fn resolve(
            table: &[(ComponentFuncId, ComponentFuncId)],
            mut id: ComponentFuncId,
        ) -> ComponentFuncId {
            for _ in 0..table.len().saturating_add(1) {
                match table.iter().find(|(from, _)| *from == id) {
                    Some((_, to)) => id = *to,
                    None => break,
                }
            }
            id
        }

        let n_before = redirects.len();
        let snapshot = redirects.clone();
        for (_, mapped) in redirects.iter_mut() {
            *mapped = resolve(&snapshot, *mapped);
        }
        let map = |id: ComponentFuncId| -> ComponentFuncId {
            redirects
                .iter()
                .find(|(from, _)| *from == id)
                .map(|(_, to)| *to)
                .unwrap_or(id)
        };

        // §24 — every legal use-site of a ComponentFuncId gets
        // rewritten. Missing any site would leak a dangling ref.
        let mut rewrites = 0usize;

        // 1. Component exports.
        c.exports.transform(|_, mut e| {
            if let ComponentExportTarget::Func(f) = e.target {
                let m = map(f);
                if m != f {
                    e.target = ComponentExportTarget::Func(m);
                    rewrites += 1;
                }
            }
            e
        });

        // 2. Component-instance items — both Instantiate and
        // FromExports carry `Vec<ComponentInstanceItem>` whose
        // `target` can be a ComponentFuncId.
        c.instances.transform(|_, mut inst| {
            match &mut inst {
                ComponentInstance::Instantiate { args, .. } => {
                    for item in args.iter_mut() {
                        if let ComponentInstanceItemRef::Func(f) = item.target {
                            let m = map(f);
                            if m != f {
                                item.target = ComponentInstanceItemRef::Func(m);
                                rewrites += 1;
                            }
                        }
                    }
                }
                ComponentInstance::FromExports(items) => {
                    for item in items.iter_mut() {
                        if let ComponentInstanceItemRef::Func(f) = item.target {
                            let m = map(f);
                            if m != f {
                                item.target = ComponentInstanceItemRef::Func(m);
                                rewrites += 1;
                            }
                        }
                    }
                }
                ComponentInstance::PassThrough(_) => {}
            }
            inst
        });

        // 3. CanonicalLower source funcs — a lower whose source is
        // being redirected must point at the survivor.
        c.core_funcs.transform(|_, mut cf| {
            if let CoreFunc::Lower(ref mut lower) = cf {
                let m = map(lower.func);
                if m != lower.func {
                    lower.func = m;
                    rewrites += 1;
                }
            }
            cf
        });

        // Apply any planned type-alias re-projections. Each plan's
        // redirect target is the survivor func (per the redirect
        // table); apply_reprojection installs the sibling type
        // aliases and sets the export's ascribed_type so the
        // outer's declared surface stays wasmparser-valid.
        let mut reprojection_count = 0usize;
        for plan in &reprojections {
            let cand = &candidates[plan.candidate_idx];
            let survivor = map(cand.result_func);
            apply_reprojection(c, plan, survivor);
            reprojection_count += 1;
        }

        let mut stats = PassStats::default();
        stats.notes.push(format!(
            "canonical-boundary-elision: {} candidate(s) — {} elided ({} refs rewritten, {} reprojected), {} rejected, {} out-of-domain",
            candidates.len(),
            n_before,
            rewrites,
            reprojection_count,
            in_domain_rejected,
            out_of_domain,
        ));
        stats.removed_entities = n_before;
        if !barrier_counts.is_empty() {
            stats.notes.push(render_barrier_table(&barrier_counts));
        }
        if ctx.explain {
            for e in elide_explanations {
                stats.notes.push(e);
            }
            for r in reject_explanations {
                stats.notes.push(r);
            }
        }
        // We don't compact arenas — DCE handles that in a follow-up
        // pass. `changed: true` invalidates cached analyses so the
        // subsequent DCE run sees the redirects.
        Ok(PassResult::changed(stats))
    }
}

fn format_elide_row(idx: usize, cand: &crate::canonical::BoundaryCandidate) -> String {
    format!(
        "CB{idx}: elided — replaced component func {:?} with {:?} (removed lower {:?} + lift {:?}, {} core-path node(s))",
        cand.result_func,
        cand.lower_source_func,
        cand.lower_owner,
        cand.lift_core_func,
        cand.core_path.len(),
    )
}

fn format_reject_row(
    idx: usize,
    cand: &crate::canonical::BoundaryCandidate,
    bs: &[ElisionBarrier],
) -> String {
    let names: Vec<String> = bs.iter().map(|b| b.to_string()).collect();
    format!(
        "CB{idx}: retained — component func {:?} kept (barriers: {})",
        cand.result_func,
        names.join(", "),
    )
}

fn render_barrier_table(counts: &BTreeMap<String, usize>) -> String {
    use std::fmt::Write as _;
    let mut s = String::from("barrier breakdown:");
    for (name, n) in counts {
        let _ = write!(s, "\n  {name}: {n}");
    }
    s
}

/// One reprojection step. Two flavors depending on what the outer
/// already has:
///
///   * **Retarget** (`outer_export_id: Some`) — the outer has an
///     existing Type-kind export whose target we swap for a fresh
///     alias-of-inner-type. The `ExportSlot` ct id (whose export
///     is the retarget victim) is `outer_ref_ct`; every Ref in
///     the lift's ty that pointed at it now transparently resolves
///     through the alias.
///   * **Synthesize** (`outer_export_id: None`) — the outer has
///     no Type export the lift's Ref points at. We ADD a fresh
///     Type-kind export projecting a new alias-of-inner-type,
///     then rebuild the func-type ascription with Refs remapped
///     from the outer's original ct id (`outer_ref_ct`) to the
///     new ExportSlot's ct id. Applies when the outer imports the
///     type (its ImportSlot's `created` id IS in wasmparser's
///     `exported_types`, but its nominal identity DIFFERS from
///     the inner's own ExportSlot identity, so a bridging export
///     is required to satisfy the retargeted func's ascription).
#[derive(Debug)]
struct TypeAliasSpec {
    /// Binary index of the outer instance we're aliasing FROM.
    instance_index: u32,
    /// Name of the type export in the inner instance — used
    /// as the alias's own `name` field when emitting
    /// `Alias::InstanceExport` (the lookup key into the nested
    /// instance's export table).
    inner_export_name: String,
    /// The existing outer Type-kind export we'll retarget, or
    /// `None` when the outer has no matching export and we need
    /// to synthesize a fresh one.
    outer_export_id: Option<crate::ir::ExportId>,
    /// The outer's original Ref ct id — used by the ascription
    /// walker: for `Retarget` specs it's the outer's existing
    /// `ExportSlot` (whose export gets its target swapped); for
    /// `Synthesize` specs it's whatever the outer Ref pointed at
    /// (typically an `ImportSlot`), and the ascription rebuild
    /// remaps Refs at that ct id to the newly-synthesized
    /// `ExportSlot` ct id.
    outer_ref_ct: crate::ir::ComponentTypeId,
    /// Only populated for `Synthesize` specs — the final export
    /// name to emit at the outer. May equal `inner_export_name`
    /// when no collision, or a suffix-renamed variant
    /// (`name`, `name-1`, `name-2`, ...) chosen by
    /// `pick_synthesize_export_name` when the inner name
    /// collides with an existing outer export.
    synthesize_export_name: Option<String>,
}

/// A full reprojection plan for one candidate. Bundles all the
/// per-named-type work plus the func-type ct id we'll ascribe
/// the retargeted run export against.
#[derive(Debug)]
struct ReprojectionPlan {
    /// The candidate we're rewriting.
    candidate_idx: usize,
    /// One entry per Ref in the lift's declared type.
    type_aliases: Vec<TypeAliasSpec>,
    /// The outer func-type ComponentTypeId to ascribe on the
    /// redirected `run` export. In V1 this is the lift's own
    /// `ty` — its refs already point at the outer's ExportSlot
    /// ct_ids, and retargeting the exports' underlying targets
    /// updates the resolution transparently.
    ascribe_ty: crate::ir::ComponentTypeId,
}

/// Build a `ReprojectionPlan` for a cross-arena named-ref
/// candidate, or return `None` when the shape doesn't match the
/// wit-component alias-and-ascribe recipe this substrate slice
/// supports (V1). Preconditions the caller must already have
/// verified: proof passed, candidate is in the milestone's
/// domain, `src_arena` is `Some(_)`, and lift's ty carries at
/// least one Ref.
fn plan_reprojection(
    cand: &crate::canonical::BoundaryCandidate,
    c: &Component,
    candidate_idx: usize,
) -> Option<ReprojectionPlan> {
    use crate::ir::{Alias, ComponentExternKind, ComponentValType};
    // Extract the outer alias driving the lower's source. Only
    // `ComponentFunc::Alias -> Alias::InstanceExport` shapes are
    // supported in V1 — other cross-arena chains are refused.
    let ComponentFunc::Alias(alias_id) =
        c.component_funcs.get(cand.lower_source_func)?
    else {
        return None;
    };
    let Alias::InstanceExport {
        kind: ComponentExternKind::Func,
        instance_index,
        ..
    } = c.aliases.get(*alias_id)?
    else {
        return None;
    };
    let instance_index = *instance_index;

    // Resolve the src func type in the inner arena so we can name
    // each Ref via the inner's export projections.
    let (src_ty, nested) = match resolve_func_type(cand.lower_source_func, c) {
        FuncTypeResolution::Resolved {
            ty,
            arena: Some(nested),
        } => (ty, nested),
        _ => return None,
    };

    // The outer's lift-func type — the ascription target.
    let ComponentFunc::Lift(lift) = c.component_funcs.get(cand.lift_owner)? else {
        return None;
    };
    let ComponentType::Func(lift_ty) = c.component_types.get(lift.ty)? else {
        return None;
    };
    if src_ty.params.len() != lift_ty.params.len() {
        return None;
    }

    // Zip param/result refs from both sides. For each Ref pair,
    // dispatch on the (outer, inner) shape:
    //
    //   * (ExportSlot, ExportSlot) — inner declared+exported
    //     the type; outer needs an alias + retarget so
    //     wasmparser can resolve the aliased func's signature.
    //     Dedup by outer export id so signatures naming the
    //     same type in multiple positions emit exactly one
    //     alias.
    //   * (ExportSlot, ImportSlot@Eq) — inner imports the type;
    //     outer's `with`-clause substitution routes the position
    //     to the outer's own type identity. No alias needed;
    //     ascription (lift.ty) points at outer's ExportSlot.
    //   * (ImportSlot@Eq, ImportSlot@Eq) — both sides import;
    //     the outer's outer scope (the caller instantiating the
    //     outer component) supplies the type, and the inner
    //     import + `with` substitution routes to the same
    //     identity. No alias, no retarget — the type is already
    //     in outer's exported_types via wasmparser's import
    //     rule. Export-synthesis slice landed 2026-09-13.
    //   * Anything else — refuse (falls back to
    //     `ComponentDomainMismatch`), including
    //     (ImportSlot, ExportSlot): the inner's ExportSlot
    //     identity would need a fresh outer-side export to
    //     bridge, and its ascription would need a synthesized
    //     func-type. Deferred.
    let mut aliases: Vec<TypeAliasSpec> = Vec::new();
    let mut visit_ref = |inner: &ComponentValType, outer: &ComponentValType| -> bool {
        let (ComponentValType::Ref(inner_id), ComponentValType::Ref(outer_id)) =
            (inner, outer)
        else {
            return true;
        };
        let inner_ty = nested.component_types.get(*inner_id);
        let outer_ty = c.component_types.get(*outer_id);
        match (outer_ty, inner_ty) {
            (
                Some(ComponentType::ExportSlot(outer_export_id)),
                Some(ComponentType::ExportSlot(inner_export_id)),
            ) => {
                let inner_export = nested.exports.get(*inner_export_id).cloned();
                let Some(inner_export) = inner_export else { return false };
                if inner_export.kind != ComponentExternKind::Type {
                    return false;
                }
                if aliases
                    .iter()
                    .any(|a| a.outer_export_id == Some(*outer_export_id))
                {
                    return true;
                }
                aliases.push(TypeAliasSpec {
                    instance_index,
                    inner_export_name: inner_export.name,
                    outer_export_id: Some(*outer_export_id),
                    outer_ref_ct: *outer_id,
                    synthesize_export_name: None,
                });
                true
            }
            (
                Some(ComponentType::ImportSlot(_)),
                Some(ComponentType::ExportSlot(inner_export_id)),
            ) => {
                // Export-synthesis case: the outer imports the type
                // (or otherwise doesn't have a matching Type export),
                // and the nested exports its own. If the outer
                // already has an export with the inner's name, the
                // rename heuristic picks a suffix-tagged variant
                // (`name-1`, `name-2`, ...) that doesn't collide
                // with either existing outer exports or synthesize
                // specs already recorded for this candidate.
                let inner_export = nested.exports.get(*inner_export_id).cloned();
                let Some(inner_export) = inner_export else { return false };
                if inner_export.kind != ComponentExternKind::Type {
                    return false;
                }
                if aliases.iter().any(|a| a.outer_ref_ct == *outer_id) {
                    return true;
                }
                let outer_name =
                    pick_synthesize_export_name(&inner_export.name, c, &aliases);
                aliases.push(TypeAliasSpec {
                    instance_index,
                    inner_export_name: inner_export.name,
                    outer_export_id: None,
                    outer_ref_ct: *outer_id,
                    synthesize_export_name: Some(outer_name),
                });
                true
            }
            (
                Some(ComponentType::ExportSlot(_)),
                Some(ComponentType::ImportSlot(inner_import_id)),
            ) => {
                let Some(imp) = nested.imports.get(*inner_import_id) else {
                    return false;
                };
                let crate::ir::ComponentTypeRef::Type(bounds) = &imp.type_ref
                else {
                    return false;
                };
                if !matches!(bounds, crate::ir::TypeBounds::Eq(_)) {
                    return false;
                }
                true
            }
            (
                Some(ComponentType::ExportSlot(outer_export_id)),
                Some(ComponentType::AliasSlot(_)),
            ) => {
                // AliasSlot inner: the nested aliased the type
                // from a further-nested instance. To bridge, we
                // look up the nested's Type-kind re-export of the
                // AliasSlot (required to appear anyway per
                // wasmparser's named-types-must-be-exported rule).
                // Using the re-export's name, treat this like the
                // (ExportSlot, ExportSlot) case: alias + retarget.
                let Some(name) =
                    nested_reexport_name_for_alias_slot(&nested, *inner_id)
                else {
                    return false;
                };
                if aliases
                    .iter()
                    .any(|a| a.outer_export_id == Some(*outer_export_id))
                {
                    return true;
                }
                aliases.push(TypeAliasSpec {
                    instance_index,
                    inner_export_name: name,
                    outer_export_id: Some(*outer_export_id),
                    outer_ref_ct: *outer_id,
                    synthesize_export_name: None,
                });
                true
            }
            (
                Some(ComponentType::ImportSlot(_)),
                Some(ComponentType::AliasSlot(_)),
            ) => {
                // Same as (ImportSlot, ExportSlot) but sourced via
                // the nested's re-export of the aliased type.
                let Some(name) =
                    nested_reexport_name_for_alias_slot(&nested, *inner_id)
                else {
                    return false;
                };
                if aliases.iter().any(|a| a.outer_ref_ct == *outer_id) {
                    return true;
                }
                let outer_name = pick_synthesize_export_name(&name, c, &aliases);
                aliases.push(TypeAliasSpec {
                    instance_index,
                    inner_export_name: name,
                    outer_export_id: None,
                    outer_ref_ct: *outer_id,
                    synthesize_export_name: Some(outer_name),
                });
                true
            }
            (
                Some(ComponentType::ImportSlot(outer_import_id)),
                Some(ComponentType::ImportSlot(inner_import_id)),
            ) => {
                // Both sides must be Eq-bounded — SubResource is
                // nominal per-scope and can't flow through
                // instantiation substitution.
                let ok = |c: &Component, iid: crate::ir::ImportId| {
                    c.imports.get(iid).and_then(|imp| {
                        let crate::ir::ComponentTypeRef::Type(b) = &imp.type_ref
                        else {
                            return None;
                        };
                        matches!(b, crate::ir::TypeBounds::Eq(_)).then_some(())
                    })
                };
                if ok(c, *outer_import_id).is_none()
                    || ok(&nested, *inner_import_id).is_none()
                {
                    return false;
                }
                true
            }
            _ => false,
        }
    };
    for (sp, lp) in src_ty.params.iter().zip(&lift_ty.params) {
        if !visit_ref(&sp.ty, &lp.ty) {
            return None;
        }
    }
    match (src_ty.result.as_ref(), lift_ty.result.as_ref()) {
        (None, None) => {}
        (Some(sr), Some(lr)) => {
            if !visit_ref(sr, lr) {
                return None;
            }
        }
        _ => return None,
    }

    // NOTE: `aliases` may be empty when every Ref pair went the
    // ImportSlot route (no alias emission required — the outer's
    // `with`-clause substitution already routes each position to
    // an outer-visible type identity). The planner still returns
    // `Some`; the applier's per-alias loop is a no-op in that
    // case and only the ascription runs.
    Some(ReprojectionPlan {
        candidate_idx,
        type_aliases: aliases,
        ascribe_ty: lift.ty,
    })
}

/// For an inner arena `AliasSlot` at `alias_slot_ct_id`, find
/// a `Type`-kind re-export whose target is that same
/// `ComponentTypeId`. Returns the re-export's name if found —
/// that name is what the outer needs to `alias_export` from
/// the nested's instance to bridge the aliased type into the
/// outer's own type space.
///
/// This handles the common wit-component-style shape where a
/// nested component aliases a Type from a further-nested
/// instance AND re-exports it (needed anyway to satisfy
/// wasmparser's named-types-must-be-exported rule when the
/// aliased type appears in an exported func's signature).
fn nested_reexport_name_for_alias_slot(
    nested: &Component,
    alias_slot_ct_id: crate::ir::ComponentTypeId,
) -> Option<String> {
    use crate::ir::ComponentExternKind;
    nested.exports.iter().find_map(|(_, e)| {
        if e.kind != ComponentExternKind::Type {
            return None;
        }
        match e.target {
            ComponentExportTarget::Type(id) if id == alias_slot_ct_id => {
                Some(e.name.clone())
            }
            _ => None,
        }
    })
}

/// Pick a unique export name for a synthesized outer Type
/// export. Starts at the inner's export name; if that collides
/// with an existing outer export OR a synthesize spec already
/// recorded for this candidate, appends `-1`, `-2`, ... until a
/// free slot is found. Returns the first non-colliding name.
fn pick_synthesize_export_name(
    inner_name: &str,
    c: &Component,
    already_planned: &[TypeAliasSpec],
) -> String {
    let taken = |name: &str| -> bool {
        c.exports.iter().any(|(_, e)| e.name == name)
            || already_planned.iter().any(|s| {
                s.synthesize_export_name
                    .as_deref()
                    .map_or(false, |n| n == name)
            })
    };
    if !taken(inner_name) {
        return inner_name.to_string();
    }
    for i in 1u32.. {
        let candidate = format!("{inner_name}-{i}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    // Unreachable in practice — the loop only exits by return.
    inner_name.to_string()
}

/// Apply a `ReprojectionPlan` to the outer `Component`: allocate
/// the type aliases + AliasSlot ct entries, retarget the matching
/// Type exports, mark the aliases sticky (so DCE won't drop
/// position-preserving entries), and set the redirected run
/// export's `ascribed_type`. Section-order threading places the
/// new alias+AliasSlot entries immediately before their retargeted
/// export so the type-space slot ordering stays coherent.
fn apply_reprojection(
    c: &mut Component,
    plan: &ReprojectionPlan,
    redirected_export_target: ComponentFuncId,
) {
    use crate::ir::{
        Alias, ComponentExternKind, ComponentFuncType, ComponentTypeRef,
        ComponentValType, Export, SectionItem,
    };
    // Ref remap: old outer Ref ct → new outer Ref ct. Populated
    // by the Synthesize path; used at the end to rebuild lift.ty
    // into a fresh func-type for the ascription.
    let mut ref_remap: Vec<(crate::ir::ComponentTypeId, crate::ir::ComponentTypeId)> =
        Vec::new();

    for spec in &plan.type_aliases {
        // 1. Add the type-alias entry.
        let alias_id = c.aliases.push(Alias::InstanceExport {
            kind: ComponentExternKind::Type,
            instance_index: spec.instance_index,
            name: spec.inner_export_name.clone(),
        });
        c.sticky_aliases.insert(alias_id);
        // 2. Add the AliasSlot ct entry — occupies a fresh
        // type-space slot at the outer.
        let alias_slot_ct = c
            .component_types
            .push(ComponentType::AliasSlot(alias_id));

        match spec.outer_export_id {
            Some(existing) => {
                // Retarget path: swap the existing Type export's
                // target for the new alias slot. Its own
                // ExportSlot ct id (the outer's Ref target in
                // lift.ty) is unchanged, so no ascription rebuild
                // is needed for this spec.
                c.exports.transform(|id, mut e| {
                    if id == existing {
                        e.target = ComponentExportTarget::Type(alias_slot_ct);
                    }
                    e
                });
                let export_pos = c.section_order.iter().position(|item| {
                    matches!(item, SectionItem::Export(eid) if *eid == existing)
                });
                let insert_at = export_pos.unwrap_or(c.section_order.len());
                c.section_order
                    .insert(insert_at, SectionItem::ComponentType(alias_slot_ct));
                c.section_order
                    .insert(insert_at, SectionItem::Alias(alias_id));
            }
            None => {
                // Synthesize path: add a fresh Type-kind export
                // projecting the alias slot, add its ExportSlot ct
                // id, and record the ref-remap entry so the
                // ascription rebuild replaces Refs at the outer's
                // original ct id with Refs at the new ExportSlot
                // ct id.
                // Use the planner-chosen name (may be
                // suffix-tagged when the inner name would collide
                // with an existing outer export). Falls back to
                // the inner name for defensiveness.
                let export_name = spec
                    .synthesize_export_name
                    .clone()
                    .unwrap_or_else(|| spec.inner_export_name.clone());
                let new_export_id = c.exports.push(Export {
                    name: export_name,
                    kind: ComponentExternKind::Type,
                    target: ComponentExportTarget::Type(alias_slot_ct),
                    ascribed_type: None,
                });
                let new_export_slot_ct = c
                    .component_types
                    .push(ComponentType::ExportSlot(new_export_id));
                // Section order: alias + AliasSlot + new Export +
                // its ExportSlot MUST land before the retargeted
                // run export so the ascription type resolves. Find
                // the earliest Export in section_order whose target
                // matches the redirected func — that's the run
                // export — and insert before it. If not found (an
                // unusual IR shape), fall back to appending.
                let run_export_pos =
                    c.section_order.iter().position(|item| match item {
                        SectionItem::Export(eid) => c
                            .exports
                            .get(*eid)
                            .map(|e| {
                                matches!(
                                    e.target,
                                    ComponentExportTarget::Func(f)
                                        if f == redirected_export_target
                                )
                            })
                            .unwrap_or(false),
                        _ => false,
                    });
                let insert_at =
                    run_export_pos.unwrap_or(c.section_order.len());
                c.section_order
                    .insert(insert_at, SectionItem::ComponentType(new_export_slot_ct));
                c.section_order
                    .insert(insert_at, SectionItem::Export(new_export_id));
                c.section_order
                    .insert(insert_at, SectionItem::ComponentType(alias_slot_ct));
                c.section_order
                    .insert(insert_at, SectionItem::Alias(alias_id));
                ref_remap.push((spec.outer_ref_ct, new_export_slot_ct));
            }
        }
    }

    // Compute the ascription's ComponentTypeId. When ref_remap is
    // empty, reuse the plan's ascribe_ty (the lift's own ty). When
    // any Ref needs remapping, build a fresh func-type by cloning
    // lift.ty and rewriting matching Refs.
    let ascribe_ty = if ref_remap.is_empty() {
        plan.ascribe_ty
    } else {
        let base = match c.component_types.get(plan.ascribe_ty) {
            Some(ComponentType::Func(ft)) => ft.clone(),
            _ => {
                let _ = plan.candidate_idx;
                return;
            }
        };
        let remap = |v: ComponentValType| -> ComponentValType {
            if let ComponentValType::Ref(id) = &v {
                for (old, new_id) in &ref_remap {
                    if id == old {
                        return ComponentValType::Ref(*new_id);
                    }
                }
            }
            v
        };
        let params = base
            .params
            .into_iter()
            .map(|mut p| {
                p.ty = remap(p.ty);
                p
            })
            .collect();
        let result = base.result.map(remap);
        let fresh = ComponentFuncType {
            params,
            result,
            async_: base.async_,
        };
        let new_ft_id = c.component_types.push(ComponentType::Func(fresh));
        // Thread the new func-type into section_order BEFORE the
        // redirected run export so the writer resolves it via
        // `component_type_idx` when emitting the ascription.
        let run_export_pos =
            c.section_order.iter().position(|item| match item {
                SectionItem::Export(eid) => c
                    .exports
                    .get(*eid)
                    .map(|e| {
                        matches!(
                            e.target,
                            ComponentExportTarget::Func(f)
                                if f == redirected_export_target
                        )
                    })
                    .unwrap_or(false),
                _ => false,
            });
        let insert_at = run_export_pos.unwrap_or(c.section_order.len());
        c.section_order
            .insert(insert_at, SectionItem::ComponentType(new_ft_id));
        new_ft_id
    };

    // Set the redirected run export's ascription.
    c.exports.transform(|_, mut e| {
        if matches!(e.target, ComponentExportTarget::Func(f) if f == redirected_export_target)
            && e.ascribed_type.is_none()
        {
            e.ascribed_type = Some(ComponentTypeRef::Func(ascribe_ty));
        }
        e
    });
    let _ = plan.candidate_idx;
}
