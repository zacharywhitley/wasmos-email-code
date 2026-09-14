//! Dead-entity elimination.
//!
//! Purpose:      remove IR entities unreachable from external exports.
//! Safety:       SAFE.
//! Preconditions:
//!               - IR passes `verify_ir` (no dangling refs going in).
//! Transformation:
//!               - Compute reachable set from every export, walking
//!                 every typed reference across arenas.
//!               - Compact each arena to keep only reachable entities
//!                 and remap surviving cross-references.
//! Preserves:
//!               - Set of exports and their observable types.
//!               - Every reference chain that reaches an export.
//! Invalidates:  every cached analysis.

use std::collections::HashSet;

use anyhow::Result;

use super::{Pass, PassContext, PassResult, PassSafety, PassStats};
use crate::ir::{
    Alias, AliasId, ArenaId, CanonicalOption, Component, ComponentExportTarget, ComponentFunc,
    ComponentFuncId, ComponentType, ComponentTypeId, ComponentTypeRef, ComponentValType, CoreFunc,
    CoreFuncId, CoreInstance, CoreInstanceId, CoreModuleId, CoreTypeId, ImportId, TypeBounds,
};

pub struct DeadEntityElimination;

impl Pass for DeadEntityElimination {
    fn name(&self) -> &'static str {
        "dce"
    }
    fn description(&self) -> &'static str {
        "Remove IR entities unreachable from external exports (§17.2)."
    }
    fn safety(&self) -> PassSafety {
        PassSafety::Safe
    }

    fn run(&mut self, c: &mut Component, ctx: &mut PassContext) -> Result<PassResult> {
        // Skip compaction when opaque IR entries are present. Their
        // encoded body bytes / raw indices reference items whose
        // liveness the reachability walker cannot inspect; dropping
        // items DCE thinks are dead would shift binary index spaces
        // out from under those opaque refs. Once the IR fully models
        // Instance/Defined/Component/Resource types + typed exports
        // and aliases, this guard can loosen.
        if has_opaque_entries(c) {
            // Diagnostic: report WHICH opaque categories blocked us
            // so `--explain` reveals what substrate work would
            // unlock DCE on this artifact. Without this note DCE
            // fires zero times on almost every real corpus artifact
            // with no visible reason.
            if ctx.explain {
                let cats = opaque_entry_categories(c);
                let total: usize = cats.values().sum();
                let mut note = format!(
                    "skipped: {total} opaque entry(ies) block compaction —"
                );
                use std::fmt::Write as _;
                for (name, count) in &cats {
                    if *count > 0 {
                        let _ = write!(note, " {name}={count}");
                    }
                }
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
        let live = ctx.reachability(c).clone();
        let removed = compact(c, &live, ctx.explain);
        let total_removed = removed.total();
        if total_removed == 0 {
            return Ok(PassResult::unchanged());
        }
        let mut notes = Vec::new();
        if ctx.explain {
            removed.push_notes(&mut notes);
        }
        Ok(PassResult::changed(PassStats {
            removed_entities: total_removed,
            notes,
        }))
    }
}

/// Does the component contain any IR entry whose internal references
/// the reachability walker cannot inspect? Used to gate every pass
/// that compacts arenas — those refs would shift binary index spaces
/// out from under the opaque entries.
///
/// **AliasSlot / aliases arena opacity — TDBA interaction (2026-09-14).**
/// Un-opaquing `ComponentType::AliasSlot` + `Alias::InstanceExport` /
/// `Alias::Outer` was investigated and blocks on a design conflict
/// with `TypeDedupByAlias`. TDBA rewrites duplicate types (live or
/// dead) into `AliasSlot(new_alias)` in place, preserving the binary
/// type-space slot. In a fixed-point pipeline, a second DCE iteration
/// then sees the TDBA-created AliasSlots whose duplicated ct_id had
/// no live upstream reference, drops them, and shifts every downstream
/// binary type-space position — invalidating export ascribed-type
/// refs (`export ... references unknown component type` at emit
/// time). Reproduced on `cognition/dist/dual-encoder-embedding.
/// clip.mock.wasm` and 15 similar cognition artifacts.
///
/// Resolution requires ONE of:
///   1. Make `TypeDedupByAlias` reachability-aware (only dedup live
///      entities via ctx.reachability).
///   2. Mark TDBA-created AliasSlots as "sticky" so DCE won't drop
///      them.
///   3. Reorder the pipeline so DCE never runs after TDBA (loses
///      DCE's post-TDBA opportunities but avoids the interaction).
///
/// Empirical byte impact of unblocking DCE on alias-carrying artifacts
/// is small (aggregate size delta at plain -O2 stays ~-0.01% because
/// wasm-opt dominates), so this stays R&D-deferred until a workload
/// makes the correctness-envelope widening worth the design work.
pub fn has_opaque_entries(c: &Component) -> bool {
    // PassThrough (Component-type entries) and AliasSlot carry
    // binary refs / alias identity we can't safely renumber under
    // compaction. Instance / Component types are opaque only when
    // their body carries `alias outer` refs into the outer arena —
    // a self-contained body has body-local refs (LocalRef /
    // structural inner Func/Defined) that don't shift under
    // outer-arena renumbering. Resource is nominal — never merged
    // or dropped by compacting passes; kept opaque to avoid
    // spurious renumbering. Defined is fully structural (its refs
    // are IR-level ComponentValType) and survives compaction
    // cleanly, so it's NOT in the list.
    let opaque_type = c.component_types.iter().any(|(_, t)| match t {
        ComponentType::PassThrough(_) | ComponentType::Resource(_) => true,
        // AliasSlot(aid) is compaction-safe: `remap_component_type`
        // remaps aid through `alias_remap`; the walker enqueues
        // `Ref::Alias(aid)` when it visits AliasSlot so a live
        // slot's underlying alias survives; and `sticky_aliases`
        // (populated by TDBA) preserves AliasSlots created
        // specifically for slot preservation so DCE's second
        // iteration can't drop them.
        ComponentType::AliasSlot(_) => false,
        // ImportSlot / ExportSlot are structural placeholders
        // with stable arena-ID payloads. The walker traces them
        // via `Ref::Import(iid)` / exports-as-roots;
        // `remap_component_type` updates ImportSlot's iid through
        // `imp_remap`; ExportSlot's eid stays valid because
        // exports aren't compacted. Compaction is safe as long
        // as the writer resolves inner ct-refs through
        // `component_type_idx` (which it does via
        // `translate_val_type_via_map` since the commit that
        // added this comment).
        ComponentType::ImportSlot(_) | ComponentType::ExportSlot(_) => false,
        // Instance/Component types block compaction only when
        // their body has deep outer-alias refs or top-level
        // OuterAlias decls we can't renumber (non-Type-kind or
        // unresolved Type-kind). Resolved Type-kind top-level
        // aliases carry `resolved_type_id`, which
        // `remap_component_type` updates through `ct_remap`, so
        // the writer's fresh `outer_type_idx` lookup yields the
        // correct post-compaction binary index.
        ComponentType::Instance(it) => it.blocks_compaction(),
        ComponentType::Component(ct) => ct.blocks_compaction(),
        _ => false,
    });
    // Exports are opaque only when the target isn't reachability-
    // traceable. `Func` / `Type` / `Module` / `Instance` /
    // `Component` are fully structural and traced via
    // `Ref::ComponentInstance` / `Ref::NestedComponent`. `Raw`
    // covers the Value index space we haven't modeled.
    let opaque_export = c
        .exports
        .iter()
        .any(|(_, e)| matches!(e.target, crate::ir::ComponentExportTarget::Raw { .. }));
    // Alias entries are compaction-safe: `InstanceExport` and
    // `Outer` reference targets outside this component's IR-typed
    // spaces (component-instance space by binary index, and outer
    // scopes) — DCE doesn't touch either. Users of these aliases
    // via `AliasId` (AliasSlot, CoreFunc::Alias) are remapped
    // through `alias_remap`, and `sticky_aliases` protects
    // position-preserving aliases from being dropped.
    let opaque_alias = false;
    let _ = &c.aliases;
    let opaque_instance = c
        .instances
        .iter()
        .any(|(_, i)| matches!(i, crate::ir::ComponentInstance::PassThrough(_)));
    let opaque_core_instance = c
        .core_instances
        .iter()
        .any(|(_, i)| matches!(i, crate::ir::CoreInstance::FromExports { .. }));
    opaque_type || opaque_export || opaque_alias || opaque_instance || opaque_core_instance
}

/// Diagnostic counterpart to `has_opaque_entries`. Returns per-
/// category counts of the opaque entries that block compaction.
/// Used by DCE's `--explain` path so corpus surveys can see which
/// substrate gap blocks compaction on a given artifact.
///
/// Categories map 1:1 to the `has_opaque_entries` clauses.
pub fn opaque_entry_categories(c: &Component) -> std::collections::BTreeMap<&'static str, usize> {
    let mut out: std::collections::BTreeMap<&'static str, usize> = std::collections::BTreeMap::new();
    let mut incr = |k: &'static str| *out.entry(k).or_default() += 1;
    for (_, t) in c.component_types.iter() {
        match t {
            ComponentType::PassThrough(_) => incr("type:PassThrough"),
            // AliasSlot / ImportSlot / ExportSlot are no longer
            // opaque — remap through alias_remap / imp_remap /
            // stable exports respectively.
            ComponentType::Resource(_) => incr("type:Resource"),
            ComponentType::Instance(it) if it.blocks_compaction() => {
                incr("type:Instance(blocks)")
            }
            ComponentType::Component(ct) if ct.blocks_compaction() => {
                incr("type:Component(blocks)")
            }
            _ => {}
        }
    }
    for (_, e) in c.exports.iter() {
        if let crate::ir::ComponentExportTarget::Raw { kind, .. } = e.target {
            match kind {
                crate::ir::ComponentExternKind::Value => incr("export:Raw(Value)"),
                _ => incr("export:Raw(unresolved)"),
            }
        }
    }
    // Aliases are no longer opacity-inducing.
    for (_, i) in c.instances.iter() {
        if matches!(i, crate::ir::ComponentInstance::PassThrough(_)) {
            incr("instance:PassThrough");
        }
    }
    for (_, i) in c.core_instances.iter() {
        if matches!(i, crate::ir::CoreInstance::FromExports { .. }) {
            incr("core_instance:FromExports");
        }
    }
    out
}

// ============================================================================
// Reachability
// ============================================================================

#[derive(Debug, Default, Clone)]
pub struct LiveSets {
    pub component_types: HashSet<ComponentTypeId>,
    pub core_types: HashSet<CoreTypeId>,
    pub component_funcs: HashSet<ComponentFuncId>,
    pub core_funcs: HashSet<CoreFuncId>,
    pub core_modules: HashSet<CoreModuleId>,
    pub core_instances: HashSet<CoreInstanceId>,
    pub aliases: HashSet<AliasId>,
    pub imports: HashSet<ImportId>,
    pub instances: HashSet<crate::ir::InstanceId>,
    pub nested_components: HashSet<crate::ir::NestedComponentId>,
    pub component_values: HashSet<crate::ir::ValueId>,
    pub component_starts: HashSet<crate::ir::ComponentStartId>,
}

/// Walk reachability from every export in `c` and mark every entity
/// transitively required to serve those exports. Imports are treated
/// as roots only when reached — an import with no reachable user is
/// dropped by `compact`.
pub fn compute_reachable(c: &Component) -> LiveSets {
    let mut live = LiveSets::default();
    let mut queue: Vec<Ref> = Vec::new();

    // Sticky-alias roots: any rewrite pass that created an alias
    // specifically to preserve a binary index-space slot (e.g.
    // `TypeDedupByAlias`) marks that alias in
    // `c.sticky_aliases`. Seed each as a reachability root so
    // compaction never drops it. The walker's Ref::Alias arm
    // handles the standard Alias-family cases; the sticky alias's
    // underlying AliasSlot (if any) becomes live via the standard
    // type-walker path when someone else references it.
    for &aid in c.sticky_aliases.iter() {
        queue.push(Ref::Alias(aid));
    }
    // Component start sections have observable side effects (they
    // run at instantiation), so seed every start as a root. The
    // walker's Ref::ComponentStart arm handles argument-value
    // liveness from there.
    for (start_id, _) in c.component_starts.iter() {
        queue.push(Ref::ComponentStart(start_id));
    }
    // AliasSlots whose alias is sticky are themselves live: they
    // occupy the preserved type-space slot in section_order and
    // dropping them would shift downstream. Seed them explicitly.
    for (ct_id, ty) in c.component_types.iter() {
        if let ComponentType::AliasSlot(aid) = ty {
            if c.sticky_aliases.contains(aid) {
                queue.push(Ref::ComponentType(ct_id));
            }
        }
    }
    for (_id, e) in c.exports.iter() {
        match e.target {
            ComponentExportTarget::Func(cf) => queue.push(Ref::ComponentFunc(cf)),
            ComponentExportTarget::Type(ct) => queue.push(Ref::ComponentType(ct)),
            ComponentExportTarget::Module(m) => queue.push(Ref::CoreModule(m)),
            ComponentExportTarget::Instance(i) => queue.push(Ref::ComponentInstance(i)),
            ComponentExportTarget::Component(n) => queue.push(Ref::NestedComponent(n)),
            // Raw exports target index spaces outside the IR — no
            // typed entity to enqueue.
            ComponentExportTarget::Raw { .. } => {}
        }
        if let Some(ref t) = e.ascribed_type {
            queue_type_ref(&mut queue, t);
        }
    }
    // Conservative seed for pass-through component types. Their
    // encoded body bytes can reference other component types by
    // index, but the IR does not model those references. To avoid
    // dropping a Func type that a pass-through inner reference needs,
    // we keep every component type live when any pass-through is
    // present. This is a temporary over-approximation that will
    // narrow as pass-through kinds get first-class IR representations.
    // Conservative seed: whenever any opacity-inducing entry
    // exists (PassThrough / Instance / Resource), keep every
    // ComponentType live because the walker cannot inspect their
    // inner refs. Defined is fully structural; AliasSlot /
    // ImportSlot / ExportSlot are structural placeholders that
    // walk correctly on their own.
    let has_opaque_seed = c.component_types.iter().any(|(_, t)| {
        matches!(
            t,
            ComponentType::PassThrough(_)
                | ComponentType::Instance(_)
                | ComponentType::Resource(_)
        )
    });
    if has_opaque_seed {
        for (id, _) in c.component_types.iter() {
            queue.push(Ref::ComponentType(id));
        }
    }

    while let Some(r) = queue.pop() {
        match r {
            Ref::ComponentFunc(id) => {
                if !live.component_funcs.insert(id) {
                    continue;
                }
                if let Some(cf) = c.component_funcs.get(id) {
                    match cf {
                        ComponentFunc::Lift(l) => {
                            queue.push(Ref::CoreFunc(l.core_func));
                            queue.push(Ref::ComponentType(l.ty));
                            queue_option_refs(&mut queue, &l.options);
                        }
                        ComponentFunc::Import(iid) => queue.push(Ref::Import(*iid)),
                        ComponentFunc::Alias(a) => queue.push(Ref::Alias(*a)),
                    }
                }
            }
            Ref::CoreFunc(id) => {
                if !live.core_funcs.insert(id) {
                    continue;
                }
                if let Some(cf) = c.core_funcs.get(id) {
                    match cf {
                        CoreFunc::Alias(a) => queue.push(Ref::Alias(*a)),
                        CoreFunc::Lower(l) => {
                            queue.push(Ref::ComponentFunc(l.func));
                            queue_option_refs(&mut queue, &l.options);
                        }
                        CoreFunc::ResourceNew(ty)
                        | CoreFunc::ResourceDrop(ty)
                        | CoreFunc::ResourceRep(ty) => {
                            queue.push(Ref::ComponentType(*ty));
                        }
                        CoreFunc::Canonical(op) => {
                            canonical_op_walk(&mut queue, op);
                        }
                    }
                }
            }
            Ref::Alias(id) => {
                if !live.aliases.insert(id) {
                    continue;
                }
                if let Some(a) = c.aliases.get(id) {
                    match a {
                        Alias::CoreInstanceExport { instance, .. } => {
                            queue.push(Ref::CoreInstance(*instance));
                        }
                        // InstanceExport / Outer aliases reference
                        // targets outside the IR's typed index
                        // spaces (component-instance space by binary
                        // index, or outer scope). No IR-level
                        // predecessor to enqueue.
                        Alias::InstanceExport { .. } | Alias::Outer { .. } => {}
                    }
                }
            }
            Ref::CoreInstance(id) => {
                if !live.core_instances.insert(id) {
                    continue;
                }
                if let Some(inst) = c.core_instances.get(id) {
                    match inst {
                        CoreInstance::Instantiate { module, args } => {
                            queue.push(Ref::CoreModule(*module));
                            for arg in args {
                                queue.push(Ref::CoreInstance(arg.instance));
                            }
                        }
                        // No IR-level refs — opaque under DCE.
                        CoreInstance::FromExports { .. } => {}
                    }
                }
            }
            Ref::CoreModule(id) => {
                live.core_modules.insert(id);
            }
            Ref::ComponentType(id) => {
                if !live.component_types.insert(id) {
                    continue;
                }
                if let Some(ty) = c.component_types.get(id) {
                    match ty {
                        ComponentType::Func(ft) => {
                            for p in &ft.params {
                                queue_val_type_refs(&mut queue, &p.ty);
                            }
                            if let Some(r) = &ft.result {
                                queue_val_type_refs(&mut queue, r);
                            }
                        }
                        // Pass-through types are round-tripped verbatim
                        // and can carry inner refs the IR doesn't yet
                        // model. To stay conservative (never delete a
                        // type that might be reached from a construct
                        // we can't inspect), we don't walk into them.
                        // The type entry itself is kept live by having
                        // been enqueued.
                        ComponentType::PassThrough(_) => {}
                        // Structural component-type entries: opaque
                        // walk-through (their inner refs are baked
                        // into body bytes). Same conservative
                        // treatment as PassThrough / Instance.
                        ComponentType::Component(_) => {}
                        // Alias-slot placeholders: the actual alias
                        // lives in the aliases arena. Enqueue it so
                        // it survives compaction.
                        ComponentType::AliasSlot(aid) => {
                            queue.push(Ref::Alias(*aid));
                        }
                        // Import-slot placeholders: the import
                        // itself lives in the imports arena.
                        ComponentType::ImportSlot(iid) => {
                            queue.push(Ref::Import(*iid));
                        }
                        // Export-slot placeholders: the export
                        // itself lives in the exports arena and
                        // is always reachable (all exports are
                        // roots). No further refs to enqueue.
                        ComponentType::ExportSlot(_) => {}
                        // Structural Instance types carry raw body
                        // bytes with inner refs the walker cannot
                        // inspect; the outer conservative seed
                        // keeps every ComponentType live. Resource
                        // types have no component-type refs.
                        ComponentType::Instance(_) | ComponentType::Resource(_) => {}
                        // Defined types are now fully structural —
                        // walk into each variant's inner
                        // ComponentValType / ComponentTypeId refs.
                        ComponentType::Defined(dt) => {
                            walk_defined_refs(&mut queue, dt);
                        }
                    }
                }
            }
            Ref::Import(id) => {
                if !live.imports.insert(id) {
                    continue;
                }
                if let Some(imp) = c.imports.get(id) {
                    queue_type_ref(&mut queue, &imp.type_ref);
                }
            }
            Ref::CoreType(id) => {
                live.core_types.insert(id);
            }
            Ref::ComponentInstance(id) => {
                if !live.instances.insert(id) {
                    continue;
                }
                if let Some(inst) = c.instances.get(id) {
                    match inst {
                        crate::ir::ComponentInstance::Instantiate { component, args } => {
                            queue.push(Ref::NestedComponent(*component));
                            for item in args {
                                enqueue_instance_item_target(&mut queue, item.target);
                            }
                        }
                        crate::ir::ComponentInstance::FromExports(items) => {
                            for item in items {
                                enqueue_instance_item_target(&mut queue, item.target);
                            }
                        }
                        crate::ir::ComponentInstance::PassThrough(_) => {}
                    }
                }
            }
            Ref::NestedComponent(id) => {
                // Nested components carry opaque bytes; the walker
                // cannot inspect their inner refs. Marking the
                // entry live is enough — compact() doesn't drop
                // nested_components today.
                live.nested_components.insert(id);
            }
            Ref::ComponentValue(id) => {
                if !live.component_values.insert(id) {
                    continue;
                }
                if let Some(v) = c.component_values.get(id) {
                    match v {
                        crate::ir::ComponentValue::Import(iid) => {
                            queue.push(Ref::Import(*iid));
                        }
                        crate::ir::ComponentValue::Alias(aid) => {
                            queue.push(Ref::Alias(*aid));
                        }
                        crate::ir::ComponentValue::Start { start, .. } => {
                            queue.push(Ref::ComponentStart(*start));
                        }
                    }
                }
            }
            Ref::ComponentStart(id) => {
                if !live.component_starts.insert(id) {
                    continue;
                }
                if let Some(s) = c.component_starts.get(id) {
                    queue.push(Ref::ComponentFunc(s.func));
                    for arg in &s.arguments {
                        queue.push(Ref::ComponentValue(*arg));
                    }
                }
            }
        }
    }

    live
}

fn queue_option_refs(queue: &mut Vec<Ref>, options: &[CanonicalOption]) {
    for o in options {
        match o {
            CanonicalOption::Realloc(cf)
            | CanonicalOption::PostReturn(cf)
            | CanonicalOption::Callback(cf) => queue.push(Ref::CoreFunc(*cf)),
            // §10 typed Memory option: keep the backing alias
            // reachable so DCE compaction can't drop the core-
            // instance-export alias that populated the core-memory
            // index space.
            CanonicalOption::Memory(aid) => queue.push(Ref::Alias(*aid)),
            // §10 typed CoreType option: keep the backing core-type
            // arena entry alive. Dormant today (reader bails on
            // core-type sections) but the walker + remap are
            // correct so the substrate is future-proof.
            CanonicalOption::CoreType(ct) => queue.push(Ref::CoreType(*ct)),
            CanonicalOption::Utf8
            | CanonicalOption::Utf16
            | CanonicalOption::CompactUtf16
            | CanonicalOption::Async
            | CanonicalOption::Gc => {}
        }
    }
}

/// Enqueue the transitive-live target of a ComponentInstanceItemRef.
/// Covers every variant so DCE traces reachability through all
/// arg-passing shapes (not just Func-kind items).
fn enqueue_instance_item_target(
    queue: &mut Vec<Ref>,
    target: crate::ir::ComponentInstanceItemRef,
) {
    match target {
        crate::ir::ComponentInstanceItemRef::Func(f) => queue.push(Ref::ComponentFunc(f)),
        crate::ir::ComponentInstanceItemRef::Module(m) => queue.push(Ref::CoreModule(m)),
        crate::ir::ComponentInstanceItemRef::Type(ct) => queue.push(Ref::ComponentType(ct)),
        crate::ir::ComponentInstanceItemRef::Component(n) => {
            queue.push(Ref::NestedComponent(n))
        }
        crate::ir::ComponentInstanceItemRef::Instance(i) => {
            queue.push(Ref::ComponentInstance(i))
        }
        crate::ir::ComponentInstanceItemRef::Value(v) => {
            queue.push(Ref::ComponentValue(v))
        }
    }
}

fn queue_val_type_refs(queue: &mut Vec<Ref>, t: &ComponentValType) {
    if let ComponentValType::Ref(id) = t {
        queue.push(Ref::ComponentType(*id));
    }
}

fn walk_defined_refs(queue: &mut Vec<Ref>, dt: &crate::ir::DefinedType) {
    use crate::ir::DefinedType as D;
    match dt {
        D::Primitive(_) | D::Flags(_) | D::Enum(_) => {}
        D::Record(fs) => {
            for f in fs {
                queue_val_type_refs(queue, &f.ty);
            }
        }
        D::Variant(cs) => {
            for c in cs {
                if let Some(t) = &c.ty {
                    queue_val_type_refs(queue, t);
                }
            }
        }
        D::List(t) | D::Option(t) => queue_val_type_refs(queue, t),
        D::Map(k, v) => {
            queue_val_type_refs(queue, k);
            queue_val_type_refs(queue, v);
        }
        D::FixedLengthList(t, _) => queue_val_type_refs(queue, t),
        D::Tuple(elems) => {
            for t in elems {
                queue_val_type_refs(queue, t);
            }
        }
        D::Result { ok, err } => {
            if let Some(t) = ok {
                queue_val_type_refs(queue, t);
            }
            if let Some(t) = err {
                queue_val_type_refs(queue, t);
            }
        }
        D::Own(ty) | D::Borrow(ty) => queue.push(Ref::ComponentType(*ty)),
        D::Stream(t) | D::Future(t) => {
            if let Some(t) = t {
                queue_val_type_refs(queue, t);
            }
        }
    }
}

fn queue_type_ref(queue: &mut Vec<Ref>, r: &ComponentTypeRef) {
    match r {
        ComponentTypeRef::Module(id) => queue.push(Ref::CoreType(*id)),
        ComponentTypeRef::Func(id)
        | ComponentTypeRef::Instance(id)
        | ComponentTypeRef::Component(id) => queue.push(Ref::ComponentType(*id)),
        ComponentTypeRef::Type(TypeBounds::Eq(id)) => queue.push(Ref::ComponentType(*id)),
        ComponentTypeRef::Type(TypeBounds::SubResource) => {}
        ComponentTypeRef::Value(v) => queue_val_type_refs(queue, v),
    }
}

enum Ref {
    ComponentType(ComponentTypeId),
    CoreType(CoreTypeId),
    ComponentFunc(ComponentFuncId),
    CoreFunc(CoreFuncId),
    CoreModule(CoreModuleId),
    CoreInstance(CoreInstanceId),
    Alias(AliasId),
    Import(ImportId),
    /// Component-value-space reachability (§60). Reached when a
    /// ComponentInstance item, an export target, or a downstream
    /// pass points at a value. `ComponentValue::Import(iid)` walks
    /// to the backing `Ref::Import`; `ComponentValue::Alias(aid)`
    /// walks to `Ref::Alias`. Values themselves are producer-only
    /// in the IR today, so a live value keeps its producer live.
    ComponentValue(crate::ir::ValueId),
    /// Component-instance-space reachability. Reached when an
    /// export or alias targets this instance. Walking marks
    /// the instance's transitive refs live — for
    /// `ComponentInstance::Instantiate` that means the referenced
    /// nested component; for `FromExports` it means each item's
    /// component-space target.
    ComponentInstance(crate::ir::InstanceId),
    /// Nested-component-space reachability. Reached when an
    /// export or alias targets this nested component. Nested
    /// bodies are opaque bytes to the walker, so we just mark
    /// the nested_component entry itself live and stop.
    NestedComponent(crate::ir::NestedComponentId),
    /// Component-start-section entry (§60). Starts have observable
    /// side effects (they run at instantiation time), so they're
    /// always seeded as reachability roots. Walking a start marks
    /// its target func + argument values live.
    ComponentStart(crate::ir::ComponentStartId),
}

// ============================================================================
// Compaction
// ============================================================================

#[derive(Debug, Default)]
struct RemovedCounts {
    component_types: usize,
    core_types: usize,
    component_funcs: usize,
    core_funcs: usize,
    core_modules: usize,
    core_instances: usize,
    aliases: usize,
    imports: usize,
}

impl RemovedCounts {
    fn total(&self) -> usize {
        self.component_types
            + self.core_types
            + self.component_funcs
            + self.core_funcs
            + self.core_modules
            + self.core_instances
            + self.aliases
            + self.imports
    }

    fn push_notes(&self, notes: &mut Vec<String>) {
        let pairs = [
            ("component types", self.component_types),
            ("core types", self.core_types),
            ("component funcs", self.component_funcs),
            ("core funcs", self.core_funcs),
            ("core modules", self.core_modules),
            ("core instances", self.core_instances),
            ("aliases", self.aliases),
            ("imports", self.imports),
        ];
        for (label, n) in pairs {
            if n > 0 {
                notes.push(format!("removed {n} {label}"));
            }
        }
    }
}

fn compact(c: &mut Component, live: &LiveSets, _explain: bool) -> RemovedCounts {
    let before = counts(c);

    let ct_remap = c
        .component_types
        .retain_remap(|id, _| live.component_types.contains(&id));
    let core_ty_remap = c
        .core_types
        .retain_remap(|id, _| live.core_types.contains(&id));
    let imp_remap = c
        .imports
        .retain_remap(|id, _| live.imports.contains(&id));
    let module_remap = c
        .core_modules
        .retain_remap(|id, _| live.core_modules.contains(&id));
    let instance_remap = c
        .core_instances
        .retain_remap(|id, _| live.core_instances.contains(&id));
    let alias_remap = c
        .aliases
        .retain_remap(|id, _| live.aliases.contains(&id));
    let cf_remap = c
        .core_funcs
        .retain_remap(|id, _| live.core_funcs.contains(&id));
    let compf_remap = c
        .component_funcs
        .retain_remap(|id, _| live.component_funcs.contains(&id));

    // Now rewrite every surviving item's cross-references.

    c.component_types
        .transform(|_, ty| remap_component_type(ty, &ct_remap, &imp_remap, &alias_remap));
    c.imports.transform(|_, imp| crate::ir::Import {
        type_ref: remap_type_ref(imp.type_ref, &ct_remap, &core_ty_remap),
        ..imp
    });
    c.core_instances
        .transform(|_, inst| remap_core_instance(inst, &module_remap, &instance_remap));
    c.aliases
        .transform(|_, a| remap_alias(a, &instance_remap));
    c.core_funcs
        .transform(|_, cf| remap_core_func(cf, &alias_remap, &compf_remap, &cf_remap, &ct_remap));
    c.component_funcs
        .transform(|_, cf| remap_component_func(cf, &cf_remap, &ct_remap, &imp_remap, &alias_remap));

    // Exports.
    for (_id, e) in c.exports.iter_mut() {
        e.target = match e.target {
            ComponentExportTarget::Func(cf) => {
                ComponentExportTarget::Func(look_up(&compf_remap, cf))
            }
            ComponentExportTarget::Type(ct) => {
                ComponentExportTarget::Type(look_up(&ct_remap, ct))
            }
            ComponentExportTarget::Module(m) => {
                ComponentExportTarget::Module(look_up(&module_remap, m))
            }
            // instances + nested_components aren't compacted by
            // DCE today, so their IDs stay valid across this pass.
            other @ (ComponentExportTarget::Instance(_)
            | ComponentExportTarget::Component(_)) => other,
            ComponentExportTarget::Raw { kind, index } => {
                ComponentExportTarget::Raw { kind, index }
            }
        };
        if let Some(t) = e.ascribed_type.take() {
            e.ascribed_type = Some(remap_type_ref(t, &ct_remap, &core_ty_remap));
        }
    }

    // Remap `sticky_aliases` across the aliases-arena compaction.
    // Sticky aliases were seeded live above so they always have a
    // Some entry in `alias_remap`; unwrap-or-old_id is defensive.
    if !c.sticky_aliases.is_empty() {
        let old: Vec<crate::ir::AliasId> = c.sticky_aliases.iter().copied().collect();
        c.sticky_aliases.clear();
        for aid in old {
            let new = alias_remap
                .get(aid.index() as usize)
                .and_then(|x| *x)
                .unwrap_or(aid);
            c.sticky_aliases.insert(new);
        }
    }

    // section_order carries IR IDs; remap each entry to the new
    // post-compaction ID, dropping entries whose target got
    // deleted. exports and component_instances aren't compacted
    // by DCE today; keep them as-is.
    if !c.section_order.is_empty() {
        c.section_order.retain_mut(|item| match item {
            crate::ir::SectionItem::ComponentType(id) => match ct_remap
                .get(id.index() as usize)
                .and_then(|x| *x)
            {
                Some(new) => {
                    *id = new;
                    true
                }
                None => false,
            },
            crate::ir::SectionItem::Import(id) => match imp_remap
                .get(id.index() as usize)
                .and_then(|x| *x)
            {
                Some(new) => {
                    *id = new;
                    true
                }
                None => false,
            },
            crate::ir::SectionItem::CoreModule(id) => match module_remap
                .get(id.index() as usize)
                .and_then(|x| *x)
            {
                Some(new) => {
                    *id = new;
                    true
                }
                None => false,
            },
            crate::ir::SectionItem::CoreInstance(id) => match instance_remap
                .get(id.index() as usize)
                .and_then(|x| *x)
            {
                Some(new) => {
                    *id = new;
                    true
                }
                None => false,
            },
            crate::ir::SectionItem::Alias(id) => match alias_remap
                .get(id.index() as usize)
                .and_then(|x| *x)
            {
                Some(new) => {
                    *id = new;
                    true
                }
                None => false,
            },
            crate::ir::SectionItem::CanonicalLift(id) => match compf_remap
                .get(id.index() as usize)
                .and_then(|x| *x)
            {
                Some(new) => {
                    *id = new;
                    true
                }
                None => false,
            },
            crate::ir::SectionItem::CanonicalLower(id) => match cf_remap
                .get(id.index() as usize)
                .and_then(|x| *x)
            {
                Some(new) => {
                    *id = new;
                    true
                }
                None => false,
            },
            // Not compacted by DCE:
            crate::ir::SectionItem::NestedComponent(_)
            | crate::ir::SectionItem::ComponentInstance(_)
            | crate::ir::SectionItem::Export(_)
            | crate::ir::SectionItem::CustomSection(_)
            | crate::ir::SectionItem::CoreType(_)
            | crate::ir::SectionItem::ComponentStart(_) => true,
        });
    }

    let after = counts(c);
    RemovedCounts {
        component_types: before.component_types - after.component_types,
        core_types: before.core_types - after.core_types,
        component_funcs: before.component_funcs - after.component_funcs,
        core_funcs: before.core_funcs - after.core_funcs,
        core_modules: before.core_modules - after.core_modules,
        core_instances: before.core_instances - after.core_instances,
        aliases: before.aliases - after.aliases,
        imports: before.imports - after.imports,
    }
}

#[derive(Default, Clone, Copy)]
struct Counts {
    component_types: usize,
    core_types: usize,
    component_funcs: usize,
    core_funcs: usize,
    core_modules: usize,
    core_instances: usize,
    aliases: usize,
    imports: usize,
}

fn counts(c: &Component) -> Counts {
    Counts {
        component_types: c.component_types.len(),
        core_types: c.core_types.len(),
        component_funcs: c.component_funcs.len(),
        core_funcs: c.core_funcs.len(),
        core_modules: c.core_modules.len(),
        core_instances: c.core_instances.len(),
        aliases: c.aliases.len(),
        imports: c.imports.len(),
    }
}

// ============================================================================
// Remapping helpers
// ============================================================================

fn look_up<I: ArenaId>(remap: &[Option<I>], id: I) -> I {
    remap
        .get(id.index() as usize)
        .and_then(|x| *x)
        .expect("attempt to remap a dropped ID — the pass kept a reference to a dead entity")
}

fn remap_component_type(
    ty: ComponentType,
    ct_remap: &[Option<ComponentTypeId>],
    imp_remap: &[Option<ImportId>],
    alias_remap: &[Option<AliasId>],
) -> ComponentType {
    match ty {
        ComponentType::Func(mut ft) => {
            for p in ft.params.iter_mut() {
                remap_val_type_in_place(&mut p.ty, ct_remap);
            }
            if let Some(ref mut r) = ft.result {
                remap_val_type_in_place(r, ct_remap);
            }
            ComponentType::Func(ft)
        }
        // Pass-through types are opaque bytes — no IR-level refs to
        // remap. If inner refs exist inside the encoded payload they
        // point at outer indices that the current DCE compaction only
        // ever renumbers monotonically for surviving entries; since
        // pass-throughs are always kept live (see the walker above),
        // pass-throughs' inner encoded indices remain valid.
        ComponentType::PassThrough(pt) => ComponentType::PassThrough(pt),
        // Alias-slot placeholders point at an alias arena id. The
        // aliases arena IS compacted (`alias_remap`), so remap
        // the aid defensively even though AliasSlot currently
        // blocks compaction via `has_opaque_entries` — this arm
        // is unreachable for surviving types today. Un-opaquing
        // AliasSlot exposed real corpus regressions (writer emits
        // `unknown component type` errors on cognition/dist);
        // deferred until we understand the interaction with
        // AliasSlot's binding into the component-type space.
        ComponentType::AliasSlot(aid) => {
            let new_aid = alias_remap
                .get(aid.index() as usize)
                .and_then(|x| *x)
                .unwrap_or(aid);
            ComponentType::AliasSlot(new_aid)
        }
        // Import-slot placeholders reference an import id. The
        // imports arena IS compacted; if we ever un-opaque
        // ImportSlot in `has_opaque_entries`, this arm should
        // remap iid through imp_remap. Today ImportSlot blocks
        // compaction so this arm isn't reached for surviving
        // types, but we still remap defensively.
        ComponentType::ImportSlot(iid) => {
            let new_iid = imp_remap
                .get(iid.index() as usize)
                .and_then(|x| *x)
                .unwrap_or(iid);
            ComponentType::ImportSlot(new_iid)
        }
        // Export-slot placeholders reference an export id;
        // exports aren't compacted so the eid stays valid.
        ComponentType::ExportSlot(eid) => ComponentType::ExportSlot(eid),
        // Resource has no IR-level refs to remap.
        other @ ComponentType::Resource(_) => other,
        // Instance and Component types carry their inner refs as
        // raw body bytes plus per-decl `resolved_type_id`
        // back-references on OuterAlias decls. Walk those and
        // remap through `ct_remap` so compaction preserves the
        // outer-alias resolution — the writer prefers
        // `resolved_type_id` over the raw binary index when
        // emitting.
        ComponentType::Instance(mut it) => {
            remap_instance_type_ct(&mut it, ct_remap);
            ComponentType::Instance(it)
        }
        ComponentType::Component(mut ct) => {
            remap_component_type_ct(&mut ct, ct_remap);
            ComponentType::Component(ct)
        }
        // Defined types are fully structural — walk each variant
        // and remap inner ComponentValType refs so cross-refs
        // survive compaction.
        ComponentType::Defined(mut dt) => {
            remap_defined_refs(&mut dt, ct_remap);
            ComponentType::Defined(dt)
        }
    }
}

/// Recursively remap `resolved_type_id` back-references inside
/// an Instance-type body — walks top-level OuterAlias decls plus
/// any nested `Instance` / `Component` inner types under Type
/// sub-decls. Needed so compaction propagates through the whole
/// body's structural refs, including deep ones now that the
/// writer emits nested bodies structurally.
fn remap_instance_type_ct(
    it: &mut crate::ir::InstanceType,
    ct_remap: &[Option<crate::ir::ComponentTypeId>],
) {
    for d in it.decls.iter_mut() {
        match d {
            crate::ir::InstanceDecl::OuterAlias {
                resolved_type_id: Some(id),
                ..
            } => {
                if let Some(new_id) = ct_remap.get(id.index() as usize).and_then(|x| *x) {
                    *id = new_id;
                }
            }
            crate::ir::InstanceDecl::Type { inner, .. } => match inner.as_deref_mut() {
                Some(crate::ir::InnerComponentType::Instance(nested_it)) => {
                    remap_instance_type_ct(nested_it, ct_remap);
                }
                Some(crate::ir::InnerComponentType::Component(nested_ct)) => {
                    remap_component_type_ct(nested_ct, ct_remap);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

/// Symmetric to `remap_instance_type_ct`.
fn remap_component_type_ct(
    ct: &mut crate::ir::NestedComponentType,
    ct_remap: &[Option<crate::ir::ComponentTypeId>],
) {
    for d in ct.decls.iter_mut() {
        match d {
            crate::ir::ComponentTypeDecl::OuterAlias {
                resolved_type_id: Some(id),
                ..
            } => {
                if let Some(new_id) = ct_remap.get(id.index() as usize).and_then(|x| *x) {
                    *id = new_id;
                }
            }
            crate::ir::ComponentTypeDecl::Type { inner, .. } => match inner.as_deref_mut() {
                Some(crate::ir::InnerComponentType::Instance(nested_it)) => {
                    remap_instance_type_ct(nested_it, ct_remap);
                }
                Some(crate::ir::InnerComponentType::Component(nested_ct)) => {
                    remap_component_type_ct(nested_ct, ct_remap);
                }
                _ => {}
            },
            _ => {}
        }
    }
}

fn remap_defined_refs(
    dt: &mut Box<crate::ir::DefinedType>,
    ct_remap: &[Option<ComponentTypeId>],
) {
    use crate::ir::DefinedType as D;
    match dt.as_mut() {
        D::Primitive(_) | D::Flags(_) | D::Enum(_) => {}
        D::Record(fs) => {
            for f in fs {
                remap_val_type_in_place(&mut f.ty, ct_remap);
            }
        }
        D::Variant(cs) => {
            for c in cs {
                if let Some(t) = c.ty.as_mut() {
                    remap_val_type_in_place(t, ct_remap);
                }
            }
        }
        D::List(t) | D::Option(t) => remap_val_type_in_place(t, ct_remap),
        D::Map(k, v) => {
            remap_val_type_in_place(k, ct_remap);
            remap_val_type_in_place(v, ct_remap);
        }
        D::FixedLengthList(t, _) => remap_val_type_in_place(t, ct_remap),
        D::Tuple(elems) => {
            for t in elems {
                remap_val_type_in_place(t, ct_remap);
            }
        }
        D::Result { ok, err } => {
            if let Some(t) = ok.as_mut() {
                remap_val_type_in_place(t, ct_remap);
            }
            if let Some(t) = err.as_mut() {
                remap_val_type_in_place(t, ct_remap);
            }
        }
        D::Own(ty) | D::Borrow(ty) => *ty = look_up(ct_remap, *ty),
        D::Stream(t) | D::Future(t) => {
            if let Some(t) = t.as_mut() {
                remap_val_type_in_place(t, ct_remap);
            }
        }
    }
}

fn remap_val_type_in_place(t: &mut ComponentValType, ct_remap: &[Option<ComponentTypeId>]) {
    if let ComponentValType::Ref(id) = t {
        *id = look_up(ct_remap, *id);
    }
}

fn remap_type_ref(
    r: ComponentTypeRef,
    ct_remap: &[Option<ComponentTypeId>],
    core_ty_remap: &[Option<CoreTypeId>],
) -> ComponentTypeRef {
    match r {
        ComponentTypeRef::Module(id) => ComponentTypeRef::Module(look_up(core_ty_remap, id)),
        ComponentTypeRef::Func(id) => ComponentTypeRef::Func(look_up(ct_remap, id)),
        ComponentTypeRef::Value(v) => {
            let mut v = v;
            remap_val_type_in_place(&mut v, ct_remap);
            ComponentTypeRef::Value(v)
        }
        ComponentTypeRef::Type(TypeBounds::Eq(id)) => {
            ComponentTypeRef::Type(TypeBounds::Eq(look_up(ct_remap, id)))
        }
        ComponentTypeRef::Type(TypeBounds::SubResource) => {
            ComponentTypeRef::Type(TypeBounds::SubResource)
        }
        ComponentTypeRef::Instance(id) => ComponentTypeRef::Instance(look_up(ct_remap, id)),
        ComponentTypeRef::Component(id) => ComponentTypeRef::Component(look_up(ct_remap, id)),
    }
}

fn remap_core_instance(
    inst: CoreInstance,
    module_remap: &[Option<CoreModuleId>],
    instance_remap: &[Option<CoreInstanceId>],
) -> CoreInstance {
    match inst {
        CoreInstance::Instantiate { module, mut args } => {
            for a in args.iter_mut() {
                a.instance = look_up(instance_remap, a.instance);
            }
            CoreInstance::Instantiate {
                module: look_up(module_remap, module),
                args,
            }
        }
        // FromExports items reference raw core index spaces the
        // IR does not track — no IR-level refs to remap. The
        // opaque guard prevents compaction when these exist, so
        // this branch is only reached during identity transforms.
        other @ CoreInstance::FromExports { .. } => other,
    }
}

fn remap_alias(a: Alias, instance_remap: &[Option<CoreInstanceId>]) -> Alias {
    match a {
        Alias::CoreInstanceExport {
            instance,
            kind,
            name,
        } => Alias::CoreInstanceExport {
            instance: look_up(instance_remap, instance),
            kind,
            name,
        },
        // InstanceExport / Outer round-trip verbatim — their binary
        // index / scope-count references live outside the IR's typed
        // index spaces and are not affected by compaction.
        other @ Alias::InstanceExport { .. } | other @ Alias::Outer { .. } => other,
    }
}

fn remap_core_func(
    cf: CoreFunc,
    alias_remap: &[Option<AliasId>],
    compf_remap: &[Option<ComponentFuncId>],
    cf_remap: &[Option<CoreFuncId>],
    ct_remap: &[Option<ComponentTypeId>],
) -> CoreFunc {
    match cf {
        CoreFunc::Alias(a) => CoreFunc::Alias(look_up(alias_remap, a)),
        CoreFunc::Lower(mut l) => {
            l.func = look_up(compf_remap, l.func);
            l.options = remap_options(l.options, cf_remap, alias_remap);
            CoreFunc::Lower(l)
        }
        CoreFunc::ResourceNew(ty) => CoreFunc::ResourceNew(look_up(ct_remap, ty)),
        CoreFunc::ResourceDrop(ty) => CoreFunc::ResourceDrop(look_up(ct_remap, ty)),
        CoreFunc::ResourceRep(ty) => CoreFunc::ResourceRep(look_up(ct_remap, ty)),
        CoreFunc::Canonical(op) => {
            CoreFunc::Canonical(remap_canonical_op(op, ct_remap, cf_remap, alias_remap))
        }
    }
}

fn canonical_op_walk(queue: &mut Vec<Ref>, op: &crate::ir::CanonicalOp) {
    use crate::ir::CanonicalOp as O;
    let push_ty = |q: &mut Vec<Ref>, t: &ComponentTypeId| q.push(Ref::ComponentType(*t));
    let push_val = |q: &mut Vec<Ref>, v: &ComponentValType| {
        if let ComponentValType::Ref(id) = v {
            q.push(Ref::ComponentType(*id));
        }
    };
    match op {
        O::ThreadSpawnRef(t)
        | O::StreamNew(t)
        | O::StreamDropReadable(t)
        | O::StreamDropWritable(t)
        | O::FutureNew(t)
        | O::FutureDropReadable(t)
        | O::FutureDropWritable(t) => push_ty(queue, t),
        O::ThreadSpawnIndirect { func_ty, .. } | O::ThreadNewIndirect { func_ty, .. } => {
            push_ty(queue, func_ty)
        }
        O::TaskReturn { result, options } => {
            if let Some(v) = result {
                push_val(queue, v);
            }
            queue_option_refs(queue, options);
        }
        O::StreamRead { ty, options }
        | O::StreamWrite { ty, options }
        | O::FutureRead { ty, options }
        | O::FutureWrite { ty, options } => {
            push_ty(queue, ty);
            queue_option_refs(queue, options);
        }
        O::StreamCancelRead { ty, .. }
        | O::StreamCancelWrite { ty, .. }
        | O::FutureCancelRead { ty, .. }
        | O::FutureCancelWrite { ty, .. } => push_ty(queue, ty),
        O::ErrorContextNew { options } | O::ErrorContextDebugMessage { options } => {
            queue_option_refs(queue, options);
        }
        _ => {}
    }
}

fn remap_canonical_op(
    op: crate::ir::CanonicalOp,
    ct_remap: &[Option<ComponentTypeId>],
    cf_remap: &[Option<CoreFuncId>],
    alias_remap: &[Option<AliasId>],
) -> crate::ir::CanonicalOp {
    use crate::ir::CanonicalOp as O;
    let map_ty = |t: ComponentTypeId| look_up(ct_remap, t);
    let map_val = |mut v: ComponentValType| {
        remap_val_type_in_place(&mut v, ct_remap);
        v
    };
    let map_opts = |o| remap_options(o, cf_remap, alias_remap);
    match op {
        O::ThreadSpawnRef(t) => O::ThreadSpawnRef(map_ty(t)),
        O::ThreadSpawnIndirect { func_ty, table_index } => O::ThreadSpawnIndirect {
            func_ty: map_ty(func_ty),
            table_index,
        },
        O::TaskReturn { result, options } => O::TaskReturn {
            result: result.map(map_val),
            options: map_opts(options),
        },
        O::StreamNew(t) => O::StreamNew(map_ty(t)),
        O::StreamRead { ty, options } => O::StreamRead {
            ty: map_ty(ty),
            options: map_opts(options),
        },
        O::StreamWrite { ty, options } => O::StreamWrite {
            ty: map_ty(ty),
            options: map_opts(options),
        },
        O::StreamCancelRead { ty, async_ } => O::StreamCancelRead {
            ty: map_ty(ty),
            async_,
        },
        O::StreamCancelWrite { ty, async_ } => O::StreamCancelWrite {
            ty: map_ty(ty),
            async_,
        },
        O::StreamDropReadable(t) => O::StreamDropReadable(map_ty(t)),
        O::StreamDropWritable(t) => O::StreamDropWritable(map_ty(t)),
        O::FutureNew(t) => O::FutureNew(map_ty(t)),
        O::FutureRead { ty, options } => O::FutureRead {
            ty: map_ty(ty),
            options: map_opts(options),
        },
        O::FutureWrite { ty, options } => O::FutureWrite {
            ty: map_ty(ty),
            options: map_opts(options),
        },
        O::FutureCancelRead { ty, async_ } => O::FutureCancelRead {
            ty: map_ty(ty),
            async_,
        },
        O::FutureCancelWrite { ty, async_ } => O::FutureCancelWrite {
            ty: map_ty(ty),
            async_,
        },
        O::FutureDropReadable(t) => O::FutureDropReadable(map_ty(t)),
        O::FutureDropWritable(t) => O::FutureDropWritable(map_ty(t)),
        O::ErrorContextNew { options } => O::ErrorContextNew {
            options: map_opts(options),
        },
        O::ErrorContextDebugMessage { options } => O::ErrorContextDebugMessage {
            options: map_opts(options),
        },
        O::ThreadNewIndirect { func_ty, table_index } => O::ThreadNewIndirect {
            func_ty: map_ty(func_ty),
            table_index,
        },
        // No inner refs to remap:
        other => other,
    }
}

fn remap_component_func(
    cf: ComponentFunc,
    cf_remap: &[Option<CoreFuncId>],
    ct_remap: &[Option<ComponentTypeId>],
    imp_remap: &[Option<ImportId>],
    alias_remap: &[Option<AliasId>],
) -> ComponentFunc {
    match cf {
        ComponentFunc::Lift(mut l) => {
            l.core_func = look_up(cf_remap, l.core_func);
            l.ty = look_up(ct_remap, l.ty);
            l.options = remap_options(l.options, cf_remap, alias_remap);
            ComponentFunc::Lift(l)
        }
        ComponentFunc::Import(iid) => ComponentFunc::Import(look_up(imp_remap, iid)),
        ComponentFunc::Alias(a) => ComponentFunc::Alias(look_up(alias_remap, a)),
    }
}

fn remap_options(
    options: Vec<CanonicalOption>,
    cf_remap: &[Option<CoreFuncId>],
    alias_remap: &[Option<AliasId>],
) -> Vec<CanonicalOption> {
    options
        .into_iter()
        .map(|o| match o {
            CanonicalOption::Realloc(cf) => CanonicalOption::Realloc(look_up(cf_remap, cf)),
            CanonicalOption::PostReturn(cf) => CanonicalOption::PostReturn(look_up(cf_remap, cf)),
            CanonicalOption::Callback(cf) => CanonicalOption::Callback(look_up(cf_remap, cf)),
            CanonicalOption::Memory(aid) => CanonicalOption::Memory(look_up(alias_remap, aid)),
            // CoreType-remap thread-through is deferred until the
            // reader lands core-type sections and the arena is
            // actually populated. Today CanonicalOption::CoreType
            // is unreachable, so a pass-through is safe.
            other => other,
        })
        .collect()
}

