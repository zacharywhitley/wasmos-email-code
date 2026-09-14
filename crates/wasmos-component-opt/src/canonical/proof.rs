//! Elision proof framework. Design §11–§20.
//!
//! Given a `BoundaryCandidate`, run every proof obligation and
//! return a `BoundaryElisionProof`. Rewrite (CBE-3+) reads
//! `verdict.is_elidable()` and refuses to touch anything else.
//!
//! The proof is intentionally **conjunctive**: every obligation
//! must pass. False negatives are acceptable; false positives are
//! not (design §20).

use crate::canonical::barriers::ElisionBarrier;
use crate::canonical::candidate::BoundaryCandidate;
use crate::canonical::options::{NormalizedCanonicalOptions, normalize_options};
use crate::canonical::requirements::{CanonicalRequirements, compute as compute_requirements};
use crate::ir::{
    Component, ComponentExportTarget, ComponentFunc, ComponentFuncType, ComponentType,
    ComponentValType, CoreFunc,
};

/// Per-obligation outcome. Split from the verdict so the analysis
/// CLI can render each row independently even when the whole
/// candidate is rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProofResult {
    Pass,
    Fail(ElisionBarrier),
}

impl ProofResult {
    pub fn is_pass(&self) -> bool {
        matches!(self, ProofResult::Pass)
    }
    pub fn barrier(&self) -> Option<&ElisionBarrier> {
        match self {
            ProofResult::Fail(b) => Some(b),
            ProofResult::Pass => None,
        }
    }
}

/// Final verdict. `Elidable` gates rewrite. `Rejected` collects
/// every barrier that fired so the CLI can render all of them at
/// once instead of first-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElisionVerdict {
    Elidable,
    Rejected(Vec<ElisionBarrier>),
}

impl ElisionVerdict {
    pub fn is_elidable(&self) -> bool {
        matches!(self, ElisionVerdict::Elidable)
    }
}

/// The eight obligations of §12–§19 rolled up per candidate.
#[derive(Debug, Clone)]
pub struct BoundaryElisionProof {
    pub type_equivalence: ProofResult,
    pub canonical_option_equivalence: ProofResult,
    pub core_path_identity: ProofResult,
    pub resource_safety: ProofResult,
    pub post_return_safety: ProofResult,
    pub async_safety: ProofResult,
    pub reentrancy_safety: ProofResult,
    pub start_effect_safety: ProofResult,
    pub verdict: ElisionVerdict,
}

/// Run every obligation against a candidate. Purely analytical —
/// makes no mutation.
pub fn prove_elidable(candidate: &BoundaryCandidate, c: &Component) -> BoundaryElisionProof {
    // Obligation 1 (§12) — component type identity.
    let type_equivalence = prove_type_equivalence(candidate, c);

    // Obligations 3, 5, 4 (§14, §16, §15) — read straight off the
    // normalized options. Resource-safety also inspects the type.
    let (lower_opts, lift_opts) = match candidate_options(candidate, c) {
        Some(p) => p,
        None => {
            // We can't classify a boundary without both sides'
            // options. Land Rejected(UnknownSemantics) rather than
            // silently omitting obligations.
            return unknown(candidate);
        }
    };
    let async_safety = prove_async(&lower_opts, &lift_opts);
    let post_return_safety = prove_post_return_safety(&lift_opts, candidate, c);
    let (canonical_option_equivalence, resource_safety) =
        prove_options_and_resources(candidate, c, &lower_opts, &lift_opts);

    // Obligation 6 (§17). Candidate detection already whitelists
    // structural forwarding — if the walk produced a candidate, the
    // path is by construction identity. Keep it as an explicit
    // proof row anyway so §27's per-row rendering has a value here.
    let core_path_identity = ProofResult::Pass;

    // Obligation 7 (§18). Wasmtime (and any spec-compliant runtime)
    // enforces a runtime "may-enter" flag: once a top-level call
    // enters a component, any subsequent `canon lift` in the same
    // component during that execution traps
    // (`cannot enter component instance`).
    //
    // A `lift(lower(F))` sandwich where `F` is itself a
    // `ComponentFunc::Lift` is precisely that shape — invoking the
    // outer lift triggers the lower, which routes through the
    // inner lift, and the second lift trips the guard. So
    // conservatively: if the lower's source is another Lift in
    // the same component, fail with `ReentrancyRisk`.
    //
    // A legitimate cross-component candidate arrives via a nested
    // component's export bridged by canonical plumbing at the
    // outer scope; the source function then materializes as
    // `ComponentFunc::Import` or `ComponentFunc::Alias`, not
    // `Lift`. Those cases pass this obligation.
    let reentrancy_safety = match c.component_funcs.get(candidate.lower_source_func) {
        Some(ComponentFunc::Lift(_)) => ProofResult::Fail(ElisionBarrier::ReentrancyRisk),
        _ => ProofResult::Pass,
    };

    // Obligation 8 (§19). Elision itself never removes instances or
    // start functions — DCE does that in a later pass. The rewrite
    // API stays decoupled from lifecycle decisions, so this is Pass
    // by construction here.
    let start_effect_safety = ProofResult::Pass;

    let rows = [
        &type_equivalence,
        &canonical_option_equivalence,
        &core_path_identity,
        &resource_safety,
        &post_return_safety,
        &async_safety,
        &reentrancy_safety,
        &start_effect_safety,
    ];
    let mut barriers: Vec<ElisionBarrier> = Vec::new();
    for row in rows {
        if let ProofResult::Fail(b) = row {
            if !barriers.contains(b) {
                barriers.push(b.clone());
            }
        }
    }
    let verdict = if barriers.is_empty() {
        ElisionVerdict::Elidable
    } else {
        ElisionVerdict::Rejected(barriers)
    };

    BoundaryElisionProof {
        type_equivalence,
        canonical_option_equivalence,
        core_path_identity,
        resource_safety,
        post_return_safety,
        async_safety,
        reentrancy_safety,
        start_effect_safety,
        verdict,
    }
}

fn unknown(_c: &BoundaryCandidate) -> BoundaryElisionProof {
    let b = ElisionBarrier::UnknownSemantics;
    BoundaryElisionProof {
        type_equivalence: ProofResult::Fail(b.clone()),
        canonical_option_equivalence: ProofResult::Fail(b.clone()),
        core_path_identity: ProofResult::Pass,
        resource_safety: ProofResult::Fail(b.clone()),
        post_return_safety: ProofResult::Fail(b.clone()),
        async_safety: ProofResult::Fail(b.clone()),
        reentrancy_safety: ProofResult::Fail(b.clone()),
        start_effect_safety: ProofResult::Fail(b.clone()),
        verdict: ElisionVerdict::Rejected(vec![b]),
    }
}

fn candidate_options(
    candidate: &BoundaryCandidate,
    c: &Component,
) -> Option<(NormalizedCanonicalOptions, NormalizedCanonicalOptions)> {
    let lower_entry = c.core_funcs.get(candidate.lower_owner)?;
    let CoreFunc::Lower(lower) = lower_entry else {
        return None;
    };
    let lift_entry = c.component_funcs.get(candidate.lift_owner)?;
    let ComponentFunc::Lift(lift) = lift_entry else {
        return None;
    };
    Some((normalize_options(&lower.options), normalize_options(&lift.options)))
}

/// §12. Component function-type identity between the lower's source
/// component function and the lift's declared result type.
fn prove_type_equivalence(
    candidate: &BoundaryCandidate,
    c: &Component,
) -> ProofResult {
    let (src_ty, src_arena) = match resolve_func_type(candidate.lower_source_func, c) {
        FuncTypeResolution::Resolved { ty, arena } => (ty, arena),
        other => return ProofResult::Fail(other.to_barrier()),
    };
    let lift = match c.component_funcs.get(candidate.lift_owner) {
        Some(ComponentFunc::Lift(l)) => l,
        _ => return ProofResult::Fail(ElisionBarrier::UnknownSemantics),
    };
    let lift_ty = match c.component_types.get(lift.ty) {
        Some(ComponentType::Func(ft)) => ft,
        _ => return ProofResult::Fail(ElisionBarrier::UnknownSemantics),
    };
    let equivalent = match &src_arena {
        // Same-arena: `src_ty` refs live in `c`, use existing
        // ComponentTypeId-equality walker.
        None => func_types_equivalent(&src_ty, lift_ty, c),
        // Cross-arena: `src_ty` refs live in `nested`, use the
        // structural walker that resolves refs against the
        // appropriate arena on each side.
        Some(nested) => cross_arena_func_types_equivalent(&src_ty, nested, lift_ty, c),
    };
    if !equivalent {
        return ProofResult::Fail(ElisionBarrier::TypeMismatch);
    }
    // Cross-arena rewrite safety belongs at the pass proper, not
    // here — retargeting the outer export at the inner alias
    // leaks the INNER arena's nominal type identities into the
    // outer's export, which needs a specific alias-and-ascribe
    // rewrite pattern to stay wasmparser-valid. The pass plans
    // that re-projection and falls back to
    // `ComponentDomainMismatch` when the plan can't be built.
    ProofResult::Pass
}

/// Structural predicate: does a component function type reference
/// any `Ref`-shaped param/result (Defined / Instance / Component /
/// Slot / Resource)? All-primitive signatures return `false` and
/// are safe to expose across arenas verbatim; anything with a
/// Ref means the signature carries a nominal type identity that
/// must be re-projected into the outer's type space before the
/// rewrite is emitted. Exposed for the CBE pass.
pub fn func_type_carries_named_ref(ty: &ComponentFuncType) -> bool {
    fn val_has_ref(v: &ComponentValType) -> bool {
        matches!(v, ComponentValType::Ref(_))
    }
    ty.params.iter().any(|p| val_has_ref(&p.ty))
        || ty.result.as_ref().map_or(false, val_has_ref)
}

/// Result of `resolve_func_type`. CBE-6 substrate: distinguishes
/// "genuinely unresolvable" (malformed alias, missing entry, non-
/// func kind) from "alias crosses into a different component
/// instance whose type space we can't inspect from the outer
/// arena". Callers translate to the appropriate barrier — the
/// latter fires the previously-latent
/// `ElisionBarrier::ComponentDomainMismatch` so downstream tooling
/// can filter cross-instance rejections without inspecting the
/// full pass log.
pub enum FuncTypeResolution {
    /// Resolved to a concrete func type. `arena` is `None` when
    /// `ty` came from the caller's outer `Component` (same-arena
    /// — the caller can compare refs directly by
    /// `ComponentTypeId`). `Some(nested)` when the resolver
    /// walked through a `ComponentInstance::Instantiate` and
    /// parsed the nested component; `ty`'s refs (if any) resolve
    /// against `nested`. Callers must use cross-arena structural
    /// equivalence in that case.
    Resolved {
        ty: ComponentFuncType,
        arena: Option<Component>,
    },
    /// Alias resolves through a `ComponentInstance::PassThrough`
    /// whose types live in opaque bytes we can't inspect.
    /// `Instantiate` cases that CANNOT be bridged (nested parse
    /// error, missing export, non-func target, etc.) also land
    /// here.
    CrossInstance,
    Unknown,
}

impl FuncTypeResolution {
    fn to_barrier(&self) -> ElisionBarrier {
        match self {
            FuncTypeResolution::Resolved { .. } => ElisionBarrier::UnknownSemantics,
            FuncTypeResolution::CrossInstance => ElisionBarrier::ComponentDomainMismatch,
            FuncTypeResolution::Unknown => ElisionBarrier::UnknownSemantics,
        }
    }
}

/// Resolve `f`'s declared component function type. Handles
/// `Lift` (carries its `ty` directly), `Import` (type from the
/// imports arena), and `Alias` when the alias resolves through a
/// `ComponentInstance::FromExports` instance whose matching
/// item points at another `ComponentFuncId` we can recurse
/// into. `Alias::InstanceExport` targeting a
/// `ComponentInstance::Instantiate` / `PassThrough` returns
/// `CrossInstance` so the caller emits
/// `ElisionBarrier::ComponentDomainMismatch` — the correct
/// diagnostic for a cross-component-instance boundary. Full
/// CBE-6 positive elision (resolving through the nested's own
/// arena) is a pending substrate slice.
pub fn resolve_func_type(
    f: crate::ir::ComponentFuncId,
    c: &Component,
) -> FuncTypeResolution {
    resolve_func_type_inner(f, c, 0)
}

const MAX_ALIAS_RESOLUTION_DEPTH: u32 = 16;

fn resolve_func_type_inner(
    f: crate::ir::ComponentFuncId,
    c: &Component,
    depth: u32,
) -> FuncTypeResolution {
    if depth > MAX_ALIAS_RESOLUTION_DEPTH {
        return FuncTypeResolution::Unknown;
    }
    let Some(entry) = c.component_funcs.get(f) else {
        return FuncTypeResolution::Unknown;
    };
    let ty_id = match entry {
        ComponentFunc::Lift(l) => l.ty,
        ComponentFunc::Import(iid) => {
            let Some(imp) = c.imports.get(*iid) else {
                return FuncTypeResolution::Unknown;
            };
            match imp.type_ref {
                crate::ir::ComponentTypeRef::Func(t) => t,
                _ => return FuncTypeResolution::Unknown,
            }
        }
        ComponentFunc::Alias(alias_id) => {
            return resolve_alias_func_type(*alias_id, c, depth);
        }
    };
    match c.component_types.get(ty_id) {
        Some(ComponentType::Func(ft)) => FuncTypeResolution::Resolved {
            ty: ft.clone(),
            arena: None,
        },
        _ => FuncTypeResolution::Unknown,
    }
}

fn resolve_alias_func_type(
    alias_id: crate::ir::AliasId,
    c: &Component,
    depth: u32,
) -> FuncTypeResolution {
    use crate::ir::{Alias, ComponentExternKind, ComponentInstance, ComponentInstanceItemRef};
    let Some(alias) = c.aliases.get(alias_id) else {
        return FuncTypeResolution::Unknown;
    };
    match alias {
        Alias::InstanceExport {
            kind: ComponentExternKind::Func,
            instance_index,
            name,
        } => {
            let Some((_iid, inst)) = c.instances.iter().nth(*instance_index as usize) else {
                return FuncTypeResolution::Unknown;
            };
            match inst {
                ComponentInstance::FromExports(items) => {
                    let Some(item) = items.iter().find(|i| i.name == *name) else {
                        return FuncTypeResolution::Unknown;
                    };
                    match item.target {
                        ComponentInstanceItemRef::Func(cf_id) => {
                            resolve_func_type_inner(cf_id, c, depth + 1)
                        }
                        _ => FuncTypeResolution::Unknown,
                    }
                }
                // CBE-6 positive slice: `Instantiate` — parse
                // the nested component, find the named export,
                // and pull out its func type when the signature
                // is PRIMITIVE-ONLY. Primitive-only types have
                // no `ComponentValType::Ref(_)` refs that would
                // need cross-arena bridging, so
                // `val_types_equivalent` (compares primitives by
                // enum equality) works verbatim.
                ComponentInstance::Instantiate { component, args: _ } => {
                    resolve_instantiate_export_func_type(*component, name, c)
                }
                // `PassThrough`: opaque round-trip bytes; the
                // export types live inside them. Still opaque
                // pending a bigger substrate.
                ComponentInstance::PassThrough(_) => FuncTypeResolution::CrossInstance,
            }
        }
        _ => FuncTypeResolution::Unknown,
    }
}

/// CBE-6 positive path. Given a nested `NestedComponentId` and
/// the name of a func-kind export from an Instantiate of that
/// nested, parse the nested's bytes, find the export, resolve
/// its func type in the NESTED's arena, and — if the signature
/// is primitive-only — return a clone the outer can compare
/// structurally against. Anything else stays `CrossInstance`.
///
/// Instantiation args CAN substitute types on the nested's
/// import boundary, but they only affect the nested's IMPORT
/// side. The EXPORT side's types are fixed by the nested's own
/// declarations. Primitive-only exports don't reference the
/// nested's arena at all, so args-substitution is irrelevant.
fn resolve_instantiate_export_func_type(
    nested_id: crate::ir::NestedComponentId,
    export_name: &str,
    c: &Component,
) -> FuncTypeResolution {
    use crate::ir::ComponentExportTarget;
    let Some(nested) = c.nested_components.get(nested_id) else {
        return FuncTypeResolution::CrossInstance;
    };
    if nested.bytes.is_empty() {
        // Nested carries no round-trippable bytes — inspection
        // substrate only; can't inspect its exports.
        return FuncTypeResolution::CrossInstance;
    }
    let nested_ir = match crate::reader::parse(&nested.bytes) {
        Ok(ir) => ir,
        Err(_) => return FuncTypeResolution::CrossInstance,
    };
    // Find the exported func by name.
    let export = nested_ir
        .exports
        .iter()
        .find(|(_, e)| e.name == export_name);
    let Some((_, export)) = export else {
        return FuncTypeResolution::CrossInstance;
    };
    let cf_id = match export.target {
        ComponentExportTarget::Func(id) => id,
        _ => return FuncTypeResolution::CrossInstance,
    };
    // Resolve the target's func type WITHIN the nested's arena.
    let nested_ft = match resolve_func_type_inner(cf_id, &nested_ir, 0) {
        FuncTypeResolution::Resolved { ty, .. } => ty,
        _ => return FuncTypeResolution::CrossInstance,
    };
    // Primitive-only signatures don't reference either arena's
    // types, so same-arena `func_types_equivalent` works. Skip
    // the cost of cloning the nested arena in that case.
    if is_primitive_only_func_type(&nested_ft) {
        return FuncTypeResolution::Resolved {
            ty: nested_ft,
            arena: None,
        };
    }
    // Ref-carrying signatures need the nested's arena for
    // structural equivalence lookup. Callers dispatch on
    // `arena.is_some()` and call
    // `cross_arena_func_types_equivalent`.
    FuncTypeResolution::Resolved {
        ty: nested_ft,
        arena: Some(nested_ir),
    }
}

fn is_primitive_only_func_type(ft: &ComponentFuncType) -> bool {
    use crate::ir::ComponentValType;
    for p in &ft.params {
        if !matches!(p.ty, ComponentValType::Primitive(_)) {
            return false;
        }
    }
    match &ft.result {
        None => true,
        Some(ComponentValType::Primitive(_)) => true,
        _ => false,
    }
}

fn func_types_equivalent(a: &ComponentFuncType, b: &ComponentFuncType, c: &Component) -> bool {
    if a.params.len() != b.params.len() {
        return false;
    }
    for (pa, pb) in a.params.iter().zip(b.params.iter()) {
        if pa.name != pb.name {
            return false;
        }
        if !val_types_equivalent(&pa.ty, &pb.ty, c) {
            return false;
        }
    }
    match (a.result.as_ref(), b.result.as_ref()) {
        (None, None) => true,
        (Some(x), Some(y)) => val_types_equivalent(x, y, c),
        _ => false,
    }
}

fn val_types_equivalent(a: &ComponentValType, b: &ComponentValType, _c: &Component) -> bool {
    match (a, b) {
        (ComponentValType::Primitive(x), ComponentValType::Primitive(y)) => x == y,
        (ComponentValType::Ref(x), ComponentValType::Ref(y)) => {
            // Structural equivalence over Ref would require walking
            // component_types; a stricter identity is fine for
            // Version 1 — the analysis errs conservatively and
            // reports TypeMismatch when we're not certain.
            x == y
        }
        (ComponentValType::LocalRef(x), ComponentValType::LocalRef(y)) => x == y,
        _ => false,
    }
}

/// CBE-6 cross-arena structural equivalence. Called when the
/// source func type resolves through a
/// `ComponentInstance::Instantiate` and refs live in the nested
/// arena. Walks both types recursively, resolving `Ref(id)` on
/// each side against its respective `Component`. Recursion is
/// depth-capped so pathological input can't loop.
///
/// Resource types are NOMINAL per component — cross-arena
/// resources are NEVER equivalent, so any `own<T>` / `borrow<T>`
/// or direct `Resource(_)` ref in either signature makes the
/// walker return false.
const CROSS_ARENA_EQUIV_DEPTH_CAP: u32 = 32;

fn cross_arena_func_types_equivalent(
    a: &ComponentFuncType,
    a_c: &Component,
    b: &ComponentFuncType,
    b_c: &Component,
) -> bool {
    if a.async_ != b.async_ {
        return false;
    }
    if a.params.len() != b.params.len() {
        return false;
    }
    for (ap, bp) in a.params.iter().zip(&b.params) {
        if ap.name != bp.name {
            return false;
        }
        if !cross_arena_val_equivalent(&ap.ty, a_c, &bp.ty, b_c, 0) {
            return false;
        }
    }
    match (a.result.as_ref(), b.result.as_ref()) {
        (None, None) => true,
        (Some(x), Some(y)) => cross_arena_val_equivalent(x, a_c, y, b_c, 0),
        _ => false,
    }
}

fn cross_arena_val_equivalent(
    a: &ComponentValType,
    a_c: &Component,
    b: &ComponentValType,
    b_c: &Component,
    depth: u32,
) -> bool {
    if depth > CROSS_ARENA_EQUIV_DEPTH_CAP {
        return false;
    }
    match (a, b) {
        (ComponentValType::Primitive(x), ComponentValType::Primitive(y)) => x == y,
        (ComponentValType::Ref(x), ComponentValType::Ref(y)) => {
            let (Some(at), Some(bt)) =
                (a_c.component_types.get(*x), b_c.component_types.get(*y))
            else {
                return false;
            };
            cross_arena_component_types_equivalent(at, a_c, bt, b_c, depth + 1)
        }
        // LocalRef would only appear inside `InnerComponentType`
        // bodies (nested instance/component TYPE bodies) —
        // never at the top-level `ComponentFuncType` walker.
        _ => false,
    }
}

/// Peel `ExportSlot` and `ImportSlot` placeholders to their
/// underlying source `ComponentType`. `Export`s of typed items
/// carry a distinct nominal-identity slot at the type-space
/// index they occupy, but the SOURCE type they project is what
/// actually determines structural equivalence. `Import`s of
/// typed items with a `TypeBounds::Eq(target)` bound also
/// project a placeholder slot whose underlying identity is the
/// bound `target`; peeling to that lets cross-arena walkers
/// compare shapes when one side reaches its type via an import
/// binding (a wit-component pattern where the inner imports a
/// type that the outer instantiates with its own definition).
///
/// The peel only follows Type-kind exports and `Eq`-bounded
/// type imports; every other target is left un-peeled and the
/// walker's default rejection stands. Depth-capped by
/// `CROSS_ARENA_EQUIV_DEPTH_CAP` so pathological chains don't
/// loop.
fn peel_export_slot<'a>(t: &'a ComponentType, c: &'a Component) -> &'a ComponentType {
    let mut cur = t;
    for _ in 0..CROSS_ARENA_EQUIV_DEPTH_CAP {
        let next_id = match cur {
            ComponentType::ExportSlot(eid) => {
                let Some(export) = c.exports.get(*eid) else {
                    return cur;
                };
                let ComponentExportTarget::Type(src_id) = export.target else {
                    return cur;
                };
                src_id
            }
            ComponentType::ImportSlot(iid) => {
                let Some(import) = c.imports.get(*iid) else {
                    return cur;
                };
                let crate::ir::ComponentTypeRef::Type(bounds) = &import.type_ref
                else {
                    return cur;
                };
                let crate::ir::TypeBounds::Eq(target) = bounds else {
                    return cur;
                };
                *target
            }
            _ => return cur,
        };
        let Some(next) = c.component_types.get(next_id) else {
            return cur;
        };
        if std::ptr::eq(cur as *const _, next as *const _) {
            return cur;
        }
        cur = next;
    }
    cur
}

/// Resolve an `AliasSlot` to the underlying type it ultimately
/// references, potentially by parsing a further-nested
/// component. Returns `Some((owned_type, owned_arena))` when the
/// alias chain resolves to a `Defined`/`Instance`/`Component`
/// type — the walker uses this to recurse cross-arena. Returns
/// `None` when the alias points into opaque bytes, an unknown
/// instance, or a shape not yet handled.
///
/// Handles the common wit-component-style shape: nested aliases
/// a Type from a further-nested component instance
/// (`Instantiate`), the further-nested exports the type. Parses
/// the further-nested's bytes once and looks up the exported
/// type by name.
fn resolve_alias_slot_to_type(
    alias_slot_id: crate::ir::ComponentTypeId,
    arena: &Component,
) -> Option<(ComponentType, Component)> {
    use crate::ir::{Alias, ComponentExternKind, ComponentInstance};
    let ComponentType::AliasSlot(alias_id) = arena.component_types.get(alias_slot_id)?
    else {
        return None;
    };
    let Alias::InstanceExport {
        kind: ComponentExternKind::Type,
        instance_index,
        name,
    } = arena.aliases.get(*alias_id)?
    else {
        return None;
    };
    // The alias's `instance_index` is a BINARY index into the
    // component-instance-index space. That space is populated by
    // Instance-kind imports + `ComponentInstance` entries. When no
    // Instance imports precede, arena position matches binary
    // index (the CBE-6 resolver relies on the same assumption).
    let (_, inst) = arena.instances.iter().nth(*instance_index as usize)?;
    let ComponentInstance::Instantiate {
        component: nested_id,
        ..
    } = inst
    else {
        return None;
    };
    let nested = arena.nested_components.get(*nested_id)?;
    if nested.bytes.is_empty() {
        return None;
    }
    let nested_ir = crate::reader::parse(&nested.bytes).ok()?;
    // Find the exported type by name.
    let (_, export) = nested_ir
        .exports
        .iter()
        .find(|(_, e)| e.name == *name)?;
    if export.kind != ComponentExternKind::Type {
        return None;
    }
    let ComponentExportTarget::Type(target_ct) = export.target else {
        return None;
    };
    let ty = nested_ir.component_types.get(target_ct)?.clone();
    // Peel export slot projections in the further-nested's arena
    // so the returned type is the underlying definition.
    let peeled = peel_export_slot(&ty, &nested_ir);
    let owned = peeled.clone();
    Some((owned, nested_ir))
}

fn cross_arena_component_types_equivalent(
    a: &ComponentType,
    a_c: &Component,
    b: &ComponentType,
    b_c: &Component,
    depth: u32,
) -> bool {
    if depth > CROSS_ARENA_EQUIV_DEPTH_CAP {
        return false;
    }
    let a = peel_export_slot(a, a_c);
    let b = peel_export_slot(b, b_c);
    // AliasSlot on either side: try to resolve through the alias
    // chain into a further-nested component and recurse. The
    // resolver returns an owned type + arena; the recursive call
    // uses those as the new (side, arena) pair.
    if let ComponentType::AliasSlot(_) = a {
        // Find the ct id for `a` in a_c. Since `a` is a peeled
        // reference into a_c, look it up by pointer identity in
        // a_c.component_types. Fall through if not found.
        if let Some(a_ct_id) = a_c
            .component_types
            .iter()
            .find(|(_, t)| std::ptr::eq(*t as *const _, a as *const _))
            .map(|(id, _)| id)
        {
            if let Some((resolved, resolved_arena)) =
                resolve_alias_slot_to_type(a_ct_id, a_c)
            {
                return cross_arena_component_types_equivalent(
                    &resolved,
                    &resolved_arena,
                    b,
                    b_c,
                    depth + 1,
                );
            }
        }
    }
    if let ComponentType::AliasSlot(_) = b {
        if let Some(b_ct_id) = b_c
            .component_types
            .iter()
            .find(|(_, t)| std::ptr::eq(*t as *const _, b as *const _))
            .map(|(id, _)| id)
        {
            if let Some((resolved, resolved_arena)) =
                resolve_alias_slot_to_type(b_ct_id, b_c)
            {
                return cross_arena_component_types_equivalent(
                    a,
                    a_c,
                    &resolved,
                    &resolved_arena,
                    depth + 1,
                );
            }
        }
    }
    match (a, b) {
        (ComponentType::Func(af), ComponentType::Func(bf)) => {
            // Nested func type — recurse.
            if af.async_ != bf.async_ || af.params.len() != bf.params.len() {
                return false;
            }
            for (ap, bp) in af.params.iter().zip(&bf.params) {
                if ap.name != bp.name {
                    return false;
                }
                if !cross_arena_val_equivalent(&ap.ty, a_c, &bp.ty, b_c, depth + 1) {
                    return false;
                }
            }
            match (af.result.as_ref(), bf.result.as_ref()) {
                (None, None) => true,
                (Some(x), Some(y)) => {
                    cross_arena_val_equivalent(x, a_c, y, b_c, depth + 1)
                }
                _ => false,
            }
        }
        (ComponentType::Defined(ad), ComponentType::Defined(bd)) => {
            cross_arena_defined_types_equivalent(ad, a_c, bd, b_c, depth + 1)
        }
        // Resource types are nominal per component.
        (ComponentType::Resource(_), ComponentType::Resource(_)) => false,
        // Everything else (Instance / Component nested type
        // bodies, AliasSlot / ImportSlot / ExportSlot placeholders,
        // PassThrough) is opaque.
        _ => false,
    }
}

fn cross_arena_defined_types_equivalent(
    a: &crate::ir::DefinedType,
    a_c: &Component,
    b: &crate::ir::DefinedType,
    b_c: &Component,
    depth: u32,
) -> bool {
    use crate::ir::DefinedType as D;
    if depth > CROSS_ARENA_EQUIV_DEPTH_CAP {
        return false;
    }
    match (a, b) {
        (D::Primitive(x), D::Primitive(y)) => x == y,
        (D::Record(x), D::Record(y)) => {
            x.len() == y.len()
                && x.iter().zip(y).all(|(af, bf)| {
                    af.name == bf.name
                        && cross_arena_val_equivalent(
                            &af.ty,
                            a_c,
                            &bf.ty,
                            b_c,
                            depth + 1,
                        )
                })
        }
        (D::Variant(x), D::Variant(y)) => {
            x.len() == y.len()
                && x.iter().zip(y).all(|(ac, bc)| {
                    ac.name == bc.name
                        && match (ac.ty.as_ref(), bc.ty.as_ref()) {
                            (None, None) => true,
                            (Some(av), Some(bv)) => cross_arena_val_equivalent(
                                av,
                                a_c,
                                bv,
                                b_c,
                                depth + 1,
                            ),
                            _ => false,
                        }
                })
        }
        (D::Tuple(x), D::Tuple(y)) => {
            x.len() == y.len()
                && x.iter().zip(y).all(|(av, bv)| {
                    cross_arena_val_equivalent(av, a_c, bv, b_c, depth + 1)
                })
        }
        (D::List(x), D::List(y)) | (D::Option(x), D::Option(y)) => {
            cross_arena_val_equivalent(x, a_c, y, b_c, depth + 1)
        }
        (D::FixedLengthList(x, xn), D::FixedLengthList(y, yn)) => {
            xn == yn && cross_arena_val_equivalent(x, a_c, y, b_c, depth + 1)
        }
        (
            D::Result { ok: aok, err: aerr },
            D::Result { ok: bok, err: berr },
        ) => {
            let ok_eq = match (aok, bok) {
                (None, None) => true,
                (Some(x), Some(y)) => {
                    cross_arena_val_equivalent(x, a_c, y, b_c, depth + 1)
                }
                _ => false,
            };
            let err_eq = match (aerr, berr) {
                (None, None) => true,
                (Some(x), Some(y)) => {
                    cross_arena_val_equivalent(x, a_c, y, b_c, depth + 1)
                }
                _ => false,
            };
            ok_eq && err_eq
        }
        (D::Flags(x), D::Flags(y)) => x == y,
        (D::Enum(x), D::Enum(y)) => x == y,
        (D::Map(ak, av), D::Map(bk, bv)) => {
            cross_arena_val_equivalent(ak, a_c, bk, b_c, depth + 1)
                && cross_arena_val_equivalent(av, a_c, bv, b_c, depth + 1)
        }
        // Own / Borrow point at Resource types — nominal, never
        // cross-arena equivalent.
        (D::Own(_), D::Own(_)) | (D::Borrow(_), D::Borrow(_)) => false,
        (D::Stream(x), D::Stream(y)) => match (x, y) {
            (None, None) => true,
            (Some(av), Some(bv)) => {
                cross_arena_val_equivalent(av, a_c, bv, b_c, depth + 1)
            }
            _ => false,
        },
        (D::Future(x), D::Future(y)) => match (x, y) {
            (None, None) => true,
            (Some(av), Some(bv)) => {
                cross_arena_val_equivalent(av, a_c, bv, b_c, depth + 1)
            }
            _ => false,
        },
        _ => false,
    }
}

/// §14 + CBE-8 refinement. Post-return runs after lifted return
/// values are consumed and canonically performs deallocation or
/// destructor work on values the canonical ABI moved through
/// linear memory. If the function type participates in no
/// memory-based dimension of the canonical representation, there
/// is nothing for post-return to deallocate — the callback
/// wouldn't observe anything on either side of an elided
/// boundary. In that case post-return elision is safe.
///
/// Concretely: if `CanonicalRequirements::requires_memory` is
/// false, we pass this obligation even when a post-return
/// callback is declared. Otherwise we bail with `PostReturn`,
/// matching the design's V1 conservative rule for the memory
/// case (design §14: "Do not try to prove it irrelevant
/// initially. This restriction can eventually be weakened if
/// analysis establishes that the associated return
/// representation is never materialized …" — that's exactly
/// the no-memory case).
fn prove_post_return_safety(
    lift: &NormalizedCanonicalOptions,
    candidate: &BoundaryCandidate,
    c: &Component,
) -> ProofResult {
    if lift.post_return.is_none() {
        return ProofResult::Pass;
    }
    let ty = match resolve_func_type(candidate.lift_owner, c) {
        // `candidate.lift_owner` is a Lift in the outer arena,
        // so `arena` is always None here. Cross-arena is
        // structurally impossible for the lift side.
        FuncTypeResolution::Resolved { ty, arena: None } => ty,
        _ => return ProofResult::Fail(ElisionBarrier::PostReturn),
    };
    let req = compute_requirements(&ty, c);
    // CBE-8: post-return runs "after the return value has been
    // fully consumed by the caller" to release resources used to
    // represent the RETURN VALUE (component-model spec, §canon
    // lift `post-return` option). Param-side allocations are
    // consumed synchronously by the lift's canonical copy and
    // don't rely on post-return for cleanup. So elision is safe
    // whenever the result side doesn't allocate — even if params
    // participate in memory (a `string` / `list<T>` param is
    // fine; only a `string` / `list<T>` return would need
    // deallocation the elided lift would skip).
    if !req.requires_realloc_for_results {
        ProofResult::Pass
    } else {
        ProofResult::Fail(ElisionBarrier::PostReturn)
    }
}

/// §16. Async / callback are hard barriers at V1.
/// CBE-9 positive elision. Rules:
///
/// - **Mixed async/sync boundary** → `Fail(Async)`. The two sides
///   speak different ABIs (sync returns via CoreType, async
///   returns via `task.return` / callback), so the sandwich is
///   not an identity — replacing it with F changes observable
///   behavior.
/// - **Both async, no callback on lift** → `Pass`. Async lift +
///   async lower with matching options form a straight-through
///   async F invocation. Elision replaces the sandwich with F
///   directly; caller and callee both see the same async ABI.
/// - **Lift has a callback** → `Fail(Callback)`. The lift's
///   callback receives the return value on the caller side.
///   Elision would bypass the callback, so an async lift with
///   `callback` is not identity-shaped and cannot elide.
/// - **Both sync** → `Pass`. The historic behavior; callback
///   would never be set here in a spec-legal binary.
///
/// Note: post_return, memory, realloc, and string_encoding
/// checks live in `prove_options_and_resources`; this proof
/// only inspects the async-specific dimensions.
///
/// Crate-visible so the §53 P2 pass
/// (`canonical_reverse_fuse`) can reuse the exact same gate for
/// its CBE-9 mirror slice — symmetric-async on `lower(lift(A))`
/// boundaries has identical soundness requirements to symmetric-
/// async on `lift(lower(F))` boundaries, so there is no reason
/// for the two orientations to grow separate helpers.
pub(crate) fn prove_async(
    lower: &NormalizedCanonicalOptions,
    lift: &NormalizedCanonicalOptions,
) -> ProofResult {
    if lower.async_ != lift.async_ {
        // Mixed ABIs — one side wraps sync, the other async.
        return ProofResult::Fail(ElisionBarrier::Async);
    }
    if lift.callback.is_some() {
        return ProofResult::Fail(ElisionBarrier::Callback);
    }
    ProofResult::Pass
}

/// §13 + §15 combined. Walk the function's parameter/result types
/// once (via `compute_requirements`), decide resource safety, then
/// compare normalized options only for the dimensions the type
/// actually participates in.
fn prove_options_and_resources(
    candidate: &BoundaryCandidate,
    c: &Component,
    lower: &NormalizedCanonicalOptions,
    lift: &NormalizedCanonicalOptions,
) -> (ProofResult, ProofResult) {
    let ty = match resolve_func_type(candidate.lift_owner, c) {
        FuncTypeResolution::Resolved { ty, arena: None } => ty,
        other => {
            let barrier = other.to_barrier();
            return (ProofResult::Fail(barrier.clone()), ProofResult::Fail(barrier));
        }
    };
    let req = compute_requirements(&ty, c);

    // CBE-7: `own<T>` and `borrow<T>` handles preserve resource-
    // table identity across the sandwich when both boundaries
    // operate on the same underlying `Resource(_)` — which
    // `prove_type_equivalence` above already enforces via
    // ComponentTypeId equality on refs. Any OTHER resource-shaped
    // use (first-class func handle, direct `Resource(_)` value,
    // Stream/Future, opaque/unresolved ref) has semantics the
    // sandwich changes, so it still fires ResourceSemantics.
    let resource = if req.uses_non_transparent_resource {
        ProofResult::Fail(ElisionBarrier::ResourceSemantics)
    } else {
        ProofResult::Pass
    };

    // §21: an option only "participates" when the type touches
    // the dimension it configures. String encoding matters iff
    // `uses_strings`; canonical memory matters iff
    // `requires_memory`; realloc matters iff the param/result
    // realloc requirement fires for the corresponding side.
    let options = if !lower.unsupported.is_empty() || !lift.unsupported.is_empty() {
        ProofResult::Fail(ElisionBarrier::UnsupportedFeature)
    } else if req.uses_strings && lower.string_encoding != lift.string_encoding {
        ProofResult::Fail(ElisionBarrier::StringEncodingMismatch)
    } else if req.requires_memory && lower.memory != lift.memory {
        ProofResult::Fail(ElisionBarrier::CanonicalMemoryMismatch)
    } else if realloc_dimension_participates(&req) && lower.realloc != lift.realloc {
        ProofResult::Fail(ElisionBarrier::ReallocMismatch)
    } else {
        ProofResult::Pass
    };

    (options, resource)
}

fn realloc_dimension_participates(req: &CanonicalRequirements) -> bool {
    req.requires_realloc_for_params || req.requires_realloc_for_results
}

/// Public helper: the elision pass uses this to decide whether a
/// candidate's type falls inside CBE-3's scalar-only domain.
pub fn is_scalar_domain(candidate: &BoundaryCandidate, c: &Component) -> bool {
    domain_requirements(candidate, c).map_or(false, |r| r.is_scalar())
}

/// CBE-4's domain: scalar leaves in flat composites (record /
/// tuple / variant / option / result / flags / enum). No memory,
/// no strings, no lists, no resources, no async.
pub fn is_flat_composite_domain(candidate: &BoundaryCandidate, c: &Component) -> bool {
    domain_requirements(candidate, c).map_or(false, |r| r.is_flat_composite())
}

/// CBE-5's domain: strings / lists / large composites permitted;
/// resources and async still rejected. Elision still gated on
/// options compatibility (see `prove_options_and_resources`).
pub fn is_memory_based_domain(candidate: &BoundaryCandidate, c: &Component) -> bool {
    domain_requirements(candidate, c).map_or(false, |r| r.is_memory_based())
}

/// CBE-7's domain: everything CBE-5 accepts PLUS `own<T>` /
/// `borrow<T>` handles. Under same-scope identity elision the
/// sandwich preserves resource-table identity so the transfer
/// is a no-op. First-class-func handles, direct `Resource(_)`
/// values, streams / futures, and opaque refs still reject.
pub fn is_resource_transparent_domain(candidate: &BoundaryCandidate, c: &Component) -> bool {
    domain_requirements(candidate, c).map_or(false, |r| r.is_resource_transparent())
}

/// CBE-9's domain: symmetric-async signatures. The type-space
/// check allows async values; `prove_async` separately checks
/// that both lift AND lower are async and lift has no callback.
pub fn is_async_symmetric_domain(candidate: &BoundaryCandidate, c: &Component) -> bool {
    domain_requirements(candidate, c).map_or(false, |r| r.is_async_symmetric())
}

fn domain_requirements(
    candidate: &BoundaryCandidate,
    c: &Component,
) -> Option<CanonicalRequirements> {
    match resolve_func_type(candidate.lift_owner, c) {
        FuncTypeResolution::Resolved { ty, arena: None } => {
            Some(compute_requirements(&ty, c))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    //! Unit tests for the CBE proof pieces. Focus for now:
    //! CBE-9 positive elision at `prove_async`.
    use super::*;
    use crate::canonical::options::NormalizedCanonicalOptions;
    use crate::ir::CoreFuncId;

    fn sync() -> NormalizedCanonicalOptions {
        NormalizedCanonicalOptions::default()
    }
    fn async_no_callback() -> NormalizedCanonicalOptions {
        let mut o = NormalizedCanonicalOptions::default();
        o.async_ = true;
        o
    }
    fn async_with_callback() -> NormalizedCanonicalOptions {
        let mut o = NormalizedCanonicalOptions::default();
        o.async_ = true;
        o.callback = Some(CoreFuncId(0));
        o
    }

    #[test]
    fn both_sync_passes() {
        assert_eq!(prove_async(&sync(), &sync()), ProofResult::Pass);
    }

    #[test]
    fn both_async_no_callback_passes() {
        // CBE-9 positive elision. Pre-slice this returned
        // Fail(Async); post-slice a symmetric-async boundary
        // with no lift callback is identity-shaped.
        assert_eq!(
            prove_async(&async_no_callback(), &async_no_callback()),
            ProofResult::Pass
        );
    }

    #[test]
    fn both_async_with_callback_fails() {
        // Lift callback receives the return value on the caller
        // side; elision would bypass it and change observable
        // behavior.
        assert_eq!(
            prove_async(&async_no_callback(), &async_with_callback()),
            ProofResult::Fail(ElisionBarrier::Callback)
        );
    }

    #[test]
    fn mixed_async_lift_sync_lower_fails() {
        assert_eq!(
            prove_async(&sync(), &async_no_callback()),
            ProofResult::Fail(ElisionBarrier::Async)
        );
    }

    #[test]
    fn mixed_sync_lift_async_lower_fails() {
        assert_eq!(
            prove_async(&async_no_callback(), &sync()),
            ProofResult::Fail(ElisionBarrier::Async)
        );
    }

    #[test]
    fn sync_with_callback_fails() {
        // Not spec-legal (callback is async-only) but the guard
        // stays in place as a defensive check.
        let mut lift = sync();
        lift.callback = Some(CoreFuncId(0));
        assert_eq!(
            prove_async(&sync(), &lift),
            ProofResult::Fail(ElisionBarrier::Callback)
        );
    }

    // ------ CBE-7 (resource-semantics) ------

    use crate::ir::{
        Component, ComponentFuncParam, ComponentFuncType, ComponentType, ComponentValType,
        CoreValType, DefinedType, ResourceType,
    };

    fn borrow_of_new_resource_func() -> (Component, ComponentFuncType) {
        // Build a component with a fresh resource type and a
        // func signature: (borrow<res>) -> u32.
        let mut c = Component::new();
        let res_id = c.component_types.push(ComponentType::Resource(ResourceType {
            rep: CoreValType::I32,
            dtor: None,
        }));
        let borrow_id = c.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Borrow(res_id),
        )));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "h".into(),
                ty: ComponentValType::Ref(borrow_id),
            }],
            result: Some(ComponentValType::Primitive(
                crate::ir::PrimitiveValType::U32,
            )),
            async_: false,
        };
        (c, ty)
    }

    #[test]
    fn cbe7_borrow_only_signature_is_transparent() {
        let (c, ty) = borrow_of_new_resource_func();
        let r = compute_requirements(&ty, &c);
        assert!(r.uses_resources, "borrow<T> flips uses_resources");
        assert!(r.uses_own_or_borrow, "borrow<T> flips uses_own_or_borrow");
        assert!(
            !r.uses_non_transparent_resource,
            "pure borrow<T> must NOT flip uses_non_transparent_resource"
        );
    }

    #[test]
    fn cbe7_first_class_local_func_value_is_transparent() {
        // Tier 3 (2026-09-13): a local `ComponentType::Func(_)`
        // used as a val-slot ref is a first-class func handle
        // whose per-instance identity is preserved by the
        // sandwich under same-scope elision — treat as
        // transparent (uses_own_or_borrow), not
        // uses_non_transparent_resource.
        let mut c = Component::new();
        let ft_id = c.component_types.push(ComponentType::Func(
            ComponentFuncType {
                params: vec![],
                result: None,
                async_: false,
            },
        ));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "callback".into(),
                ty: ComponentValType::Ref(ft_id),
            }],
            result: None,
            async_: false,
        };
        let r = compute_requirements(&ty, &c);
        assert!(
            r.uses_own_or_borrow,
            "local first-class func value must flip uses_own_or_borrow"
        );
        assert!(
            !r.uses_non_transparent_resource,
            "local first-class func value must NOT flip \
             uses_non_transparent_resource"
        );
    }

    // ------ CBE-8 (post-return) ------

    #[test]
    fn cbe8_requirements_split_param_string_result_scalar() {
        // params: (string) -> u32. Param string flips
        // requires_memory + requires_realloc_for_params, but
        // NOT requires_realloc_for_results (result is scalar).
        let c = Component::new();
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "s".into(),
                ty: ComponentValType::Primitive(crate::ir::PrimitiveValType::String),
            }],
            result: Some(ComponentValType::Primitive(
                crate::ir::PrimitiveValType::U32,
            )),
            async_: false,
        };
        let r = compute_requirements(&ty, &c);
        assert!(r.requires_memory);
        assert!(r.requires_realloc_for_params);
        assert!(
            !r.requires_realloc_for_results,
            "scalar u32 result must not flip requires_realloc_for_results"
        );
    }

    #[test]
    fn cbe8_requirements_result_string_flips_realloc_for_results() {
        // params: (u32) -> string. Result string DOES flip
        // requires_realloc_for_results — post-return elision
        // must fail here.
        let c = Component::new();
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "n".into(),
                ty: ComponentValType::Primitive(crate::ir::PrimitiveValType::U32),
            }],
            result: Some(ComponentValType::Primitive(
                crate::ir::PrimitiveValType::String,
            )),
            async_: false,
        };
        let r = compute_requirements(&ty, &c);
        assert!(r.requires_realloc_for_results);
    }

    #[test]
    fn cbe7_stream_and_future_are_out_of_domain() {
        // Post-Tier-5, `stream<>` / `future<>` no longer flip
        // `uses_non_transparent_resource` — the channel's
        // per-instance identity is preserved by the same
        // same-scope argument as `own<T>` / `borrow<T>`. The
        // gate that keeps Cbe7 out is the async-values flag
        // (Cbe7 is the sync-only domain). Cbe9 is what accepts
        // symmetric-async stream / future sandwiches.
        let mut c = Component::new();
        let stream_id = c.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Stream(None),
        )));
        let ty = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "s".into(),
                ty: ComponentValType::Ref(stream_id),
            }],
            result: None,
            async_: false,
        };
        let r = compute_requirements(&ty, &c);
        assert!(r.uses_async_values);
        assert!(
            !r.uses_non_transparent_resource,
            "Tier 5 item 15: stream<> is channel-transparent"
        );
        assert!(
            !r.is_resource_transparent(),
            "async-values gate must still keep Cbe7 domain out"
        );
        assert!(
            r.is_async_symmetric(),
            "Cbe9's domain gate accepts transparent stream<>"
        );
    }

    // ------ CBE-6 positive path ------

    /// CBE-6 positive: alias through Instantiate whose nested
    /// exports a primitive-only Func resolves. Pre-slice this
    /// was `CrossInstance` (→ ComponentDomainMismatch);
    /// post-slice `resolve_instantiate_export_func_type` parses
    /// the nested's bytes, finds the export, and returns the
    /// primitive-only signature owned.
    #[test]
    fn cbe6_instantiate_export_primitive_only_resolves() {
        use crate::ir::{
            Alias, ComponentExternKind, ComponentFunc, ComponentInstance, Export,
            ComponentExportTarget, Import, NestedComponent, ComponentTypeRef,
        };

        // Build a minimal nested component whose ONLY notable
        // structure is a Func-typed import + Export.
        let mut nested = Component::new();
        let nested_ft = nested.component_types.push(ComponentType::Func(
            ComponentFuncType {
                params: vec![ComponentFuncParam {
                    name: "n".into(),
                    ty: ComponentValType::Primitive(crate::ir::PrimitiveValType::U32),
                }],
                result: Some(ComponentValType::Primitive(
                    crate::ir::PrimitiveValType::U32,
                )),
                async_: false,
            },
        ));
        let imp_id = nested.imports.push(Import {
            name: "external".into(),
            type_ref: ComponentTypeRef::Func(nested_ft),
        });
        let nested_cf = nested.component_funcs.push(ComponentFunc::Import(imp_id));
        let _exp = nested.exports.push(Export {
            name: "run".into(),
            kind: ComponentExternKind::Func,
            target: ComponentExportTarget::Func(nested_cf),
            ascribed_type: None,
        });

        // Encode the nested to bytes.
        let nested_bytes = crate::writer::encode(&nested).expect("encode nested");

        // Outer: nest the component, instantiate it, alias into
        // its `run` export.
        let mut outer = Component::new();
        let nested_id = outer.nested_components.push(NestedComponent {
            bytes: nested_bytes,
        });
        let _inst = outer.instances.push(ComponentInstance::Instantiate {
            component: nested_id,
            args: Vec::new(),
        });
        let alias_id = outer.aliases.push(Alias::InstanceExport {
            kind: ComponentExternKind::Func,
            instance_index: 0,
            name: "run".into(),
        });
        let cf_id = outer.component_funcs.push(ComponentFunc::Alias(alias_id));

        // Resolver must now return `Resolved` with the nested's
        // primitive-only signature. `arena` must be None since
        // primitive-only doesn't need cross-arena bridging.
        let res = resolve_func_type(cf_id, &outer);
        match res {
            FuncTypeResolution::Resolved { ty: ft, arena } => {
                assert!(
                    arena.is_none(),
                    "primitive-only nested export must set arena=None"
                );
                assert_eq!(ft.params.len(), 1);
                assert_eq!(ft.params[0].name, "n");
                assert!(matches!(
                    ft.params[0].ty,
                    ComponentValType::Primitive(crate::ir::PrimitiveValType::U32)
                ));
                assert!(matches!(
                    ft.result,
                    Some(ComponentValType::Primitive(crate::ir::PrimitiveValType::U32))
                ));
            }
            other => panic!(
                "expected Resolved for primitive-only Instantiate export; got kind {}",
                match other {
                    FuncTypeResolution::CrossInstance => "CrossInstance",
                    FuncTypeResolution::Unknown => "Unknown",
                    FuncTypeResolution::Resolved { .. } => unreachable!(),
                }
            ),
        }
    }

    /// Positive: an Instantiate export whose func signature
    /// carries a `ComponentValType::Ref(_)` now returns
    /// `Resolved { arena: Some(_) }` — the resolver carries the
    /// nested's parsed IR so `prove_type_equivalence` can walk
    /// both arenas structurally. Cross-arena bridging landed
    /// alongside this positive path.
    #[test]
    fn cbe6_instantiate_export_with_ref_resolves_cross_arena() {
        use crate::ir::{
            Alias, ComponentExternKind, ComponentFunc, ComponentInstance, Export,
            ComponentExportTarget, Import, NestedComponent, ComponentTypeRef,
            DefinedType,
        };

        let mut nested = Component::new();
        // A DEFINED record type (has a ref shape).
        let rec_id = nested.component_types.push(ComponentType::Defined(
            Box::new(DefinedType::Enum(vec!["A".into(), "B".into()])),
        ));
        let ft_id = nested.component_types.push(ComponentType::Func(
            ComponentFuncType {
                params: vec![ComponentFuncParam {
                    name: "e".into(),
                    ty: ComponentValType::Ref(rec_id),
                }],
                result: None,
                async_: false,
            },
        ));
        let imp_id = nested.imports.push(Import {
            name: "external".into(),
            type_ref: ComponentTypeRef::Func(ft_id),
        });
        let nested_cf = nested.component_funcs.push(ComponentFunc::Import(imp_id));
        let _ = nested.exports.push(Export {
            name: "run".into(),
            kind: ComponentExternKind::Func,
            target: ComponentExportTarget::Func(nested_cf),
            ascribed_type: None,
        });
        let nested_bytes = crate::writer::encode(&nested).expect("encode nested");

        let mut outer = Component::new();
        let nested_id = outer.nested_components.push(NestedComponent {
            bytes: nested_bytes,
        });
        let _ = outer.instances.push(ComponentInstance::Instantiate {
            component: nested_id,
            args: Vec::new(),
        });
        let alias_id = outer.aliases.push(Alias::InstanceExport {
            kind: ComponentExternKind::Func,
            instance_index: 0,
            name: "run".into(),
        });
        let cf_id = outer.component_funcs.push(ComponentFunc::Alias(alias_id));

        match resolve_func_type(cf_id, &outer) {
            FuncTypeResolution::Resolved { ty, arena: Some(_) } => {
                assert_eq!(ty.params.len(), 1);
                assert_eq!(ty.params[0].name, "e");
                assert!(matches!(ty.params[0].ty, ComponentValType::Ref(_)));
            }
            other => panic!(
                "expected Resolved with Some(arena) for ref-carrying \
                 nested export; got kind {}",
                match other {
                    FuncTypeResolution::Resolved { arena: None, .. } =>
                        "Resolved(arena=None)",
                    FuncTypeResolution::CrossInstance => "CrossInstance",
                    FuncTypeResolution::Unknown => "Unknown",
                    FuncTypeResolution::Resolved { arena: Some(_), .. } => unreachable!(),
                }
            ),
        }
    }

    // ------ CBE-6 cross-arena walker ------

    /// Cross-arena equivalence on identical enum shapes in
    /// distinct components returns true — the walker resolves
    /// both `Ref(id)` sides against their respective arenas.
    #[test]
    fn cross_arena_walker_matches_identical_enums() {
        use crate::ir::DefinedType;

        let mut ca = Component::new();
        let en_a = ca.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "blue".into()]),
        )));

        let mut cb = Component::new();
        let en_b = cb.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "blue".into()]),
        )));

        let a = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "color".into(),
                ty: ComponentValType::Ref(en_a),
            }],
            result: None,
            async_: false,
        };
        let b = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "color".into(),
                ty: ComponentValType::Ref(en_b),
            }],
            result: None,
            async_: false,
        };
        assert!(cross_arena_func_types_equivalent(&a, &ca, &b, &cb));
    }

    #[test]
    fn cross_arena_walker_rejects_different_enum_shape() {
        use crate::ir::DefinedType;

        let mut ca = Component::new();
        let en_a = ca.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "blue".into()]),
        )));

        let mut cb = Component::new();
        let en_b = cb.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "green".into()]),
        )));

        let a = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "c".into(),
                ty: ComponentValType::Ref(en_a),
            }],
            result: None,
            async_: false,
        };
        let b = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "c".into(),
                ty: ComponentValType::Ref(en_b),
            }],
            result: None,
            async_: false,
        };
        assert!(!cross_arena_func_types_equivalent(&a, &ca, &b, &cb));
    }

    /// CBE-4 substrate: an ExportSlot placeholder in the func-type
    /// slot compares equivalent to the same-shaped Defined enum in
    /// a sibling arena. Without the peel, the walker would fall
    /// through to `_ => false` on `(ExportSlot, Defined)` and
    /// spuriously reject the sandwich.
    #[test]
    fn cross_arena_walker_peels_export_slot_to_defined() {
        use crate::ir::{ComponentExternKind, DefinedType};

        let mut ca = Component::new();
        let en_a = ca.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "blue".into()]),
        )));
        let exp_a = ca.exports.push(crate::ir::Export {
            name: "color".into(),
            kind: ComponentExternKind::Type,
            target: ComponentExportTarget::Type(en_a),
            ascribed_type: None,
        });
        let slot_a = ca.component_types.push(ComponentType::ExportSlot(exp_a));

        let mut cb = Component::new();
        let en_b = cb.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "blue".into()]),
        )));

        let a = ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Ref(slot_a)),
            async_: false,
        };
        let b = ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Ref(en_b)),
            async_: false,
        };
        assert!(cross_arena_func_types_equivalent(&a, &ca, &b, &cb));
        // Symmetric — peel works from either side.
        assert!(cross_arena_func_types_equivalent(&b, &cb, &a, &ca));
    }

    /// CBE-4 substrate: an ImportSlot placeholder with a
    /// `TypeBounds::Eq(target)` bound peels through the bound to
    /// the target type. Lets the cross-arena walker compare a
    /// nested component's imported-type-typed func-signature
    /// against a sibling arena's Defined type without spuriously
    /// rejecting on the `(ImportSlot, Defined)` catch-all.
    #[test]
    fn cross_arena_walker_peels_import_slot_via_eq_bound() {
        use crate::ir::{
            ComponentTypeRef, DefinedType, Import, TypeBounds,
        };

        let mut ca = Component::new();
        let en_a = ca.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "blue".into()]),
        )));
        // Import bound `eq` to the local enum — projects an
        // ImportSlot at a new type-space slot.
        let imp_a = ca.imports.push(Import {
            name: "traffic-light".into(),
            type_ref: ComponentTypeRef::Type(TypeBounds::Eq(en_a)),
        });
        let slot_a = ca.component_types.push(ComponentType::ImportSlot(imp_a));

        let mut cb = Component::new();
        let en_b = cb.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "blue".into()]),
        )));

        let a = ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Ref(slot_a)),
            async_: false,
        };
        let b = ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Ref(en_b)),
            async_: false,
        };
        assert!(cross_arena_func_types_equivalent(&a, &ca, &b, &cb));
        assert!(cross_arena_func_types_equivalent(&b, &cb, &a, &ca));
    }

    /// SubResource-bounded imports have nominal identity and
    /// MUST NOT peel — the walker leaves them un-peeled and the
    /// default rejection stands.
    #[test]
    fn cross_arena_walker_does_not_peel_import_slot_subresource_bound() {
        use crate::ir::{
            ComponentTypeRef, DefinedType, Import, TypeBounds,
        };

        let mut ca = Component::new();
        let imp_a = ca.imports.push(Import {
            name: "handle".into(),
            type_ref: ComponentTypeRef::Type(TypeBounds::SubResource),
        });
        let slot_a = ca.component_types.push(ComponentType::ImportSlot(imp_a));

        let mut cb = Component::new();
        let en_b = cb.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "blue".into()]),
        )));

        let a = ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Ref(slot_a)),
            async_: false,
        };
        let b = ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Ref(en_b)),
            async_: false,
        };
        assert!(!cross_arena_func_types_equivalent(&a, &ca, &b, &cb));
    }

    /// CBE-4 substrate: an `AliasSlot` whose alias resolves
    /// through an `Instantiate` of a further-nested component is
    /// peeled to that component's exported type. The walker
    /// parses the further-nested's bytes on demand.
    #[test]
    fn cross_arena_walker_peels_alias_slot_via_instantiate() {
        use crate::ir::{
            Alias, ComponentExternKind, ComponentInstance, DefinedType,
            NestedComponent,
        };
        use wasm_encoder::{
            ComponentBuilder, ComponentExportKind,
        };

        // Deep-nested: declares + exports "traffic-light".
        let deep_bytes = {
            let mut d = ComponentBuilder::default();
            let (enum_ty, e_enc) = d.type_defined(None);
            e_enc.enum_type(["red", "amber", "green"]);
            let _ = d.export(
                "traffic-light",
                ComponentExportKind::Type,
                enum_ty,
                None,
            );
            d.finish()
        };

        // Arena A: hand-built nested-like IR that embeds
        // deep_bytes, instantiates it, and aliases its
        // "traffic-light" type into a fresh AliasSlot.
        let mut ca = Component::new();
        let deep_id = ca
            .nested_components
            .push(NestedComponent { bytes: deep_bytes });
        let _inst = ca.instances.push(ComponentInstance::Instantiate {
            component: deep_id,
            args: Vec::new(),
        });
        let alias_id = ca.aliases.push(Alias::InstanceExport {
            kind: ComponentExternKind::Type,
            instance_index: 0,
            name: "traffic-light".into(),
        });
        let slot_a = ca
            .component_types
            .push(ComponentType::AliasSlot(alias_id));

        // Arena B: plain Defined enum with the same shape.
        let mut cb = Component::new();
        let en_b = cb.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "amber".into(), "green".into()]),
        )));

        let a = ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Ref(slot_a)),
            async_: false,
        };
        let b = ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Ref(en_b)),
            async_: false,
        };
        assert!(cross_arena_func_types_equivalent(&a, &ca, &b, &cb));
        // Symmetric.
        assert!(cross_arena_func_types_equivalent(&b, &cb, &a, &ca));
    }

    /// AliasSlot pointing at an alias whose target instance is
    /// NOT a decomposable `Instantiate` (or whose nested has no
    /// matching Type export) stays un-peeled — the walker
    /// declines and falls through to the default rejection.
    #[test]
    fn cross_arena_walker_declines_alias_slot_without_target() {
        use crate::ir::{Alias, ComponentExternKind, DefinedType};

        // Arena A: an AliasSlot pointing at an alias that
        // targets a non-existent instance (no ComponentInstance
        // entries in the arena).
        let mut ca = Component::new();
        let alias_id = ca.aliases.push(Alias::InstanceExport {
            kind: ComponentExternKind::Type,
            instance_index: 0,
            name: "missing".into(),
        });
        let slot_a = ca
            .component_types
            .push(ComponentType::AliasSlot(alias_id));

        let mut cb = Component::new();
        let en_b = cb.component_types.push(ComponentType::Defined(Box::new(
            DefinedType::Enum(vec!["red".into(), "amber".into()]),
        )));

        let a = ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Ref(slot_a)),
            async_: false,
        };
        let b = ComponentFuncType {
            params: vec![],
            result: Some(ComponentValType::Ref(en_b)),
            async_: false,
        };
        assert!(!cross_arena_func_types_equivalent(&a, &ca, &b, &cb));
    }

    /// Cross-arena resources are nominal per component — even
    /// structurally-identical resource types on both sides are
    /// NOT equivalent under the walker.
    #[test]
    fn cross_arena_walker_rejects_resources() {
        use crate::ir::{CoreValType, ResourceType};

        let mut ca = Component::new();
        let res_a = ca.component_types.push(ComponentType::Resource(ResourceType {
            rep: CoreValType::I32,
            dtor: None,
        }));

        let mut cb = Component::new();
        let res_b = cb.component_types.push(ComponentType::Resource(ResourceType {
            rep: CoreValType::I32,
            dtor: None,
        }));

        let a = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "h".into(),
                ty: ComponentValType::Ref(res_a),
            }],
            result: None,
            async_: false,
        };
        let b = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "h".into(),
                ty: ComponentValType::Ref(res_b),
            }],
            result: None,
            async_: false,
        };
        assert!(!cross_arena_func_types_equivalent(&a, &ca, &b, &cb));
    }

    /// Recursion inside a nested record — walker follows both
    /// sides in lockstep.
    #[test]
    fn cross_arena_walker_matches_nested_record() {
        use crate::ir::DefinedType;

        let build = || -> (Component, crate::ir::ComponentTypeId) {
            let mut c = Component::new();
            // record { name: string, age: u32 }
            let rec = c.component_types.push(ComponentType::Defined(Box::new(
                DefinedType::Record(vec![
                    crate::ir::RecordField {
                        name: "name".into(),
                        ty: ComponentValType::Primitive(
                            crate::ir::PrimitiveValType::String,
                        ),
                    },
                    crate::ir::RecordField {
                        name: "age".into(),
                        ty: ComponentValType::Primitive(
                            crate::ir::PrimitiveValType::U32,
                        ),
                    },
                ]),
            )));
            (c, rec)
        };

        let (ca, rec_a) = build();
        let (cb, rec_b) = build();

        let a = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "person".into(),
                ty: ComponentValType::Ref(rec_a),
            }],
            result: None,
            async_: false,
        };
        let b = ComponentFuncType {
            params: vec![ComponentFuncParam {
                name: "person".into(),
                ty: ComponentValType::Ref(rec_b),
            }],
            result: None,
            async_: false,
        };
        assert!(cross_arena_func_types_equivalent(&a, &ca, &b, &cb));
    }
}
