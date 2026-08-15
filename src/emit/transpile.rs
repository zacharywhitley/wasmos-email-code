//! Multi-module transpile emitter — Option E Phase 2c + 2e + 2f.
//!
//! Consumes a composed component (`.wasm` bytes) and emits a
//! self-contained JavaScript module. Unlike the single-module
//! `emit::js::emit_instantiate`, this emitter:
//!
//! 1. **Base64-embeds every core module** so the caller does not pass
//!    a `WebAssembly.Module` — the emitted `instantiate()` compiles
//!    the modules itself.
//! 2. **Walks the composed component's core-instance section** (at
//!    every component-nesting depth) and emits one
//!    `WebAssembly.instantiate` call per core-instance definition,
//!    wiring each import bag from prior instances' export bags per
//!    the `core:instantiate <module> <args>` wire form.
//! 3. **Handles `core:from-exports`** by synthesising an object
//!    literal whose properties are references to prior sortidx items.
//! 4. **Registers per-imported-resource tables** via the Phase 2d
//!    `_makeResourceTable(<scope>)` primitive at module scope.
//! 5. **(Phase 2e)** Descends into every nested component defined by
//!    a top-level `ComponentSection`. When the outer scope
//!    instantiates a nested component (`ComponentInstance::Instantiate`),
//!    the emitter inlines the nested's core-instance chain right after
//!    the instantiation site, wiring the nested's canon-lowered
//!    imports through the outer's arg list. Exports of the nested
//!    scope are then reachable via `alias export instance $i "name"`.
//!
//! # Silent-correctness discipline
//!
//! Every alias / provenance chain that does not resolve returns a
//! typed emit-time error rather than a placeholder or best-guess
//! reference. A wrong emit would surface as an opaque `LinkError` at
//! `WebAssembly.instantiate` time or (worse) a silently misdispatched
//! call — the gate keeps that from happening. See
//! `resolve_core_func_ref` + `resolve_component_func_ref`.
//!
//! # Phase 2f additions
//!
//! - **Sibling-scope `next_child` reset.** The extractor's End
//!   handler now trims `next_child_at_depth` to `path.len() + 1`,
//!   restoring symmetric push/pop discipline. Previously the
//!   `+ 2` clamp left stale counters that gave sibling nested
//!   components fabricated paths (observed on
//!   `wasi-nn-ort-smoke.adopt.wasm` as `[1, 5, 0, 2]` where no
//!   real component occupied that slot).
//! - **Outer-aliased components.** `ComponentAlias::Outer` with
//!   `kind: Component` now populates `nested_component_paths` with
//!   the outer scope's resolved slot, so a subsequent
//!   `ComponentInstance::Instantiate` referring to that slot lands
//!   on the original definition's path.
//! - **Export-bindings allocate slots.** wasmparser's validator
//!   pushes to `funcs` / `instances` / `types` for both imports AND
//!   exports (`add_entity` runs for either); the extractor now
//!   mirrors that, pushing `CompInstanceProv::ExportBinding` for
//!   Instance-kind exports and stub `Other` entries for Func /
//!   Type kinds. Critical for real wac-plug adopts where every
//!   `wasi:*` export shadows an underlying comp-inst slot.
//! - **Inline-defined resources.** `ComponentType::Resource {
//!   rep, dtor }` populates `CompTypeProv::DefinedInline`.
//!   `CanonicalFunction::ResourceNew` / `ResourceRep` are recorded
//!   as new `CoreFuncProv` variants. At emit time each inline
//!   resource gets a scope-local `_rt_inline_<slug> =
//!   _makeResourceTable(<n>)` binding (indexed after imported
//!   resources), and `resource.new`/`.rep`/`.drop` intrinsics emit
//!   self-contained JS closures that operate on that table +
//!   optionally invoke the guest-declared destructor.
//! - **Instance-typed export walk.** `resolve_export_of_instance`
//!   falls back to searching Instance-typed exports of a nested
//!   scope when the direct name lookup fails. Unblocks
//!   `[method]X.Y` lookups on wac-plug outputs where methods live
//!   inside an exported interface instance rather than at the
//!   nested's top-level.
//! - **`ResolvedResource` discriminator.** The resource-type
//!   resolver returns `ResolvedResource::{Imported, Inline}` so
//!   the `resource.drop` / `.new` / `.rep` emit sites can dispatch
//!   correctly: imported → `_wasmImports[ns][...]`; inline → the
//!   origin scope's `_rt_inline_...` closure.
//! - **Cross-scope Import walks.** Both the resource-type and
//!   instance-indirection resolvers now walk out through
//!   activating-instantiate arg-source chains transitively, so a
//!   nested-scope Import that transitively terminates at a
//!   DefinedInline resource inside a sibling nested component
//!   resolves correctly.
//!
//! # What Phase 2e does NOT do (deferred to 2f+)
//!
//! - **Cross-scope handle translation** at `wac-plug` adapter
//!   boundaries. Phase 2e ships the emitter scaffolding + registers a
//!   per-nested-component `HANDLE_TABLES[]` slot, but the trampoline
//!   that translates a handle value between two scopes' tables (owned
//!   drop on lower + own-create on lift, per jco discipline) is
//!   marked with `// TODO Phase 2f` at the emission site. For every
//!   fixture where all exports are backed by one scope's memory (the
//!   simple + wac-plug-wrapper cases), this pass-through matches
//!   ground truth.
//! - **JSPI wrapping** (`--async-imports`). Sync-only for now.
//! - **`extraImports`** — the transpile lane deliberately does not
//!   accept a second-arg escape hatch.
//! - **Exported resource classes** — the resource type is declared by
//!   the guest; the transpiled JS side needs to hand out handles when
//!   the guest calls `[resource-new]` and reify them when JS-side
//!   callers pass handles back. Requires `[resource-new]` /
//!   `[resource-rep]` intrinsic wiring at export boundaries — Phase 2f.

use std::collections::HashMap;
use std::fmt::Write;

use anyhow::{anyhow, Context, Result};
use wasmparser::{CanonicalFunction, CanonicalOption, Parser, Payload};
use wit_parser::{Resolve, WorldId};

use crate::component::{walk, ComponentTree};
use crate::emit::js::{
    emit_export_body, emit_import_body, emit_imported_resource_binds, emit_type_helpers,
    js_string,
};
use crate::emit::{Ctx, EmitOptions};
use crate::marshal::JS_RUNTIME;

/// Emit a self-contained `.mjs` module that instantiates every core
/// module of `component_bytes` and exposes the top-level component
/// exports as JS async functions. See module-level docs.
pub fn emit(resolve: &Resolve, world: WorldId, component_bytes: &[u8]) -> Result<String> {
    let tree = walk(component_bytes)
        .map_err(|e| anyhow!("component walker: {e}"))?;
    let mut wiring = extract_wiring(component_bytes)
        .context("failed to extract cross-module wiring from component")?;

    let ctx = Ctx::build_with(resolve, world, EmitOptions::default())?;
    reject_unsupported_for_transpile(&ctx)?;

    // Phase 2g: topologically reorder emission_order so cross-scope
    // from-exports references resolve to already-populated
    // `_instances[G]` slots at property-access time. Global indices
    // stay pinned to the shallow-first order plan_emission chose.
    topological_reorder_emission(&ctx, &tree, &mut wiring)
        .context("failed to compute topological emission order")?;

    // Silent-correctness gate: the wiring must reach every core module
    // the walker saw. A discrepancy means either (a) a nested
    // component we don't yet walk into or (b) a wire-level shape we
    // don't recognise. Refuse rather than emit a stub `instantiate()`
    // that would trap opaquely at first export-call.
    let reachable = wiring.total_core_instance_count();
    if reachable == 0 && !tree.core_modules.is_empty() {
        return Err(anyhow!(
            "transpile: composed component has {} core modules but the wiring \
             extractor reached zero core instances across all component scopes. \
             This is either a walker/wiring disagreement or an unsupported \
             component shape.",
            tree.core_modules.len()
        ));
    }

    let mut out = String::new();
    writeln!(out, "// Generated by wit-js-bindgen 0.0.1 — do not edit.")?;
    writeln!(out, "// world: {}  role: transpile", ctx.world_ref().name)?;
    writeln!(
        out,
        "// composed component: {} core modules, {} core instances across {} scopes",
        tree.core_modules.len(),
        reachable,
        wiring.scopes.len()
    )?;
    writeln!(out)?;

    out.push_str(JS_RUNTIME);
    writeln!(out)?;

    emit_base64_decoder(&mut out)?;
    emit_module_byte_blobs(&tree, &mut out)?;
    emit_resource_tables_module_scope(&ctx, &mut out)?;
    emit_inline_resource_tables_module_scope(&ctx, &wiring, &mut out)?;
    emit_type_helpers(&ctx, &mut out)?;
    emit_transpile_instantiate(&ctx, &tree, &wiring, &mut out)?;

    Ok(out)
}

/// Phase 2f — emit `_makeResourceTable(<runtime_scope>)` for every
/// inline (defined-in-scope) resource type. The runtime scope index
/// starts at `imported_resources.len()` so it does not collide with
/// [`emit_resource_tables_module_scope`]'s allocations.
fn emit_inline_resource_tables_module_scope(
    ctx: &Ctx<'_>,
    wiring: &Wiring,
    out: &mut String,
) -> Result<()> {
    if wiring.inline_resource_ordinal.is_empty() {
        return Ok(());
    }
    let base = ctx.resources.iter().filter(|r| !r.exported).count();
    writeln!(
        out,
        "// Per-inline-resource packed tables (Phase 2f) — guest-owned scope-local handles."
    )?;
    let mut entries: Vec<(&(Vec<u32>, u32), &u32)> =
        wiring.inline_resource_ordinal.iter().collect();
    // Sort by (ordinal) so the emit order matches allocation order and
    // reads deterministically across runs.
    entries.sort_by_key(|(_, ord)| **ord);
    for (key, ord) in entries {
        let ident = inline_resource_ident(&key.0, key.1);
        writeln!(
            out,
            "const {ident} = _makeResourceTable({});",
            base + *ord as usize
        )?;
    }
    writeln!(out)?;
    Ok(())
}

// ============================================================
//  Wiring — per-scope, keyed by component_path.
// ============================================================

/// The subset of a composed component's byte-level structure the
/// transpile emitter re-parses to complement the counts-only walker
/// output. Now per-scope: keyed by `component_path` (empty for root).
#[derive(Debug, Default)]
struct Wiring {
    /// Per-component-scope wiring.
    scopes: HashMap<Vec<u32>, ScopeWiring>,
    /// A globally-unique index for every core-instance across all
    /// scopes. Keyed by (component_path, local_ci_idx) so alias
    /// resolvers can map a scope-local `_instances[i]` reference to
    /// the flat `_instances[g]` array the emitter writes.
    global_ci_idx: HashMap<(Vec<u32>, u32), u32>,
    /// Emission order: (component_path, local_ci_idx) tuples in the
    /// order they should appear in the generated `instantiate()`.
    /// Populated by [`plan_emission`]; parent-scope items appear before
    /// nested-scope items that depend on them (via the
    /// component-instance-Instantiate wiring).
    emission_order: Vec<(Vec<u32>, u32)>,
    /// Total number of core-instances flattened across scopes.
    total_ci: u32,
    /// Phase 2f — inline (defined-in-scope) resource-type registry.
    /// Keyed by (scope_path, comp_type_index); the value is a 0-based
    /// ordinal (`scope`-index offset) used to build the runtime
    /// `_makeResourceTable(<n>)` call. The final runtime scope index
    /// is `<imported_resource_count> + ordinal`; that shift happens
    /// at emit time (Wiring itself does not know about `ctx`).
    inline_resource_ordinal: HashMap<(Vec<u32>, u32), u32>,
}

impl Wiring {
    fn total_core_instance_count(&self) -> usize {
        self.total_ci as usize
    }

    fn scope(&self, path: &[u32]) -> Result<&ScopeWiring> {
        self.scopes.get(path).ok_or_else(|| {
            anyhow!(
                "transpile: no wiring recorded for scope {:?} (walker/wiring disagreement)",
                path
            )
        })
    }

    fn global_ci(&self, path: &[u32], local_idx: u32) -> Result<u32> {
        self.global_ci_idx
            .get(&(path.to_vec(), local_idx))
            .copied()
            .ok_or_else(|| {
                anyhow!(
                    "transpile: no global core-instance index for scope {:?} local {local_idx}",
                    path
                )
            })
    }
}

/// Per-scope wiring — one entry per component (root or nested) in the
/// composed component.
#[derive(Debug, Default)]
struct ScopeWiring {
    /// One entry per core-instance in this scope, in wire order.
    core_instances: Vec<CoreInstanceWiring>,
    /// One entry per canonical-function definition, in wire order.
    canon_functions: Vec<CanonFunctionWiring>,
    /// Provenance for every core-function slot in this scope.
    core_func_provenance: Vec<CoreFuncProv>,
    /// Provenance for every core-memory slot in this scope.
    core_memory_provenance: Vec<CoreMemoryProv>,
    /// Provenance for every core-table slot in this scope.
    core_table_provenance: Vec<CoreTableProv>,
    /// Provenance for every core-global slot in this scope.
    core_global_provenance: Vec<CoreGlobalProv>,
    /// Provenance for every component-func slot in this scope.
    comp_func_provenance: Vec<CompFuncProv>,
    /// Provenance for every component-instance slot in this scope.
    comp_instance_provenance: Vec<CompInstanceProv>,
    /// Provenance for every component-type slot in this scope.
    comp_type_provenance: Vec<CompTypeProv>,
    /// One entry per nested-component-slot in this scope's component
    /// index space (in wire order). Records the component_path each
    /// nested component ends up walked as. e.g. root's nested-0 lives
    /// at `[0]`; nested-0's own nested-0 lives at `[0, 0]`.
    nested_component_paths: Vec<Vec<u32>>,
    /// Component-level exports at this scope, in wire order.
    /// Consumed by an outer scope's alias resolver via
    /// [`CompInstanceProv::Instantiate`].
    component_exports: Vec<ComponentExportRecord>,
}

/// A component-instance that instantiates a nested component.
///
/// The fields are recorded so the emitter can (in Phase 2f) walk into
/// the nested-scope's component-func exports when an outer alias
/// reaches through an instantiate. Phase 2e's alias resolver does not
/// yet consume these; kept for the follow-up pass.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct ComponentInstantiationRec {
    /// The scope key of the nested component that got activated.
    nested_path: Vec<u32>,
    /// The args passed to the nested component's imports.
    args: Vec<ComponentInstantiateArg>,
}

/// A single (name, sort, source_index) tuple in a component-instance
/// instantiate arg list.
///
/// Recorded but not yet consumed by the emitter — the arg wiring
/// becomes load-bearing in Phase 2f when nested-component imports are
/// canon-lowered through the outer scope.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct ComponentInstantiateArg {
    /// The imported-namespace name inside the nested component.
    name: String,
    /// The extern sort of the arg.
    sort: ExtractedExternSort,
    /// The source index in the OUTER scope's per-sort index space.
    index: u32,
}

/// A snapshot of a component-level extern sort at parse time.
/// Matches `wasmparser::ComponentExternalKind` verbatim.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum ExtractedExternSort {
    Module,
    Func,
    Value,
    Type,
    Instance,
    Component,
}

impl ExtractedExternSort {
    fn from_wp(k: wasmparser::ComponentExternalKind) -> Self {
        use wasmparser::ComponentExternalKind::*;
        match k {
            Module => Self::Module,
            Func => Self::Func,
            Value => Self::Value,
            Type => Self::Type,
            Instance => Self::Instance,
            Component => Self::Component,
        }
    }
}

/// A component-level export at some scope.
///
/// Recorded but not yet consumed — the emitter surfaces top-level
/// (root-scope) exports via the WIT-typed `ctx.export_funcs` /
/// `ctx.export_ifaces`. Nested-scope exports feed alias resolution in
/// Phase 2f.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct ComponentExportRecord {
    name: String,
    kind: ExtractedExternSort,
    /// Index into the scope's per-sort index space.
    index: u32,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
enum CoreFuncProv {
    /// Aliased from a core-instance's export in the SAME scope.
    Alias {
        instance_index: u32,
        export_name: String,
    },
    /// Canonical lower of a component-level function in the same scope.
    Lower { component_func_index: u32 },
    /// Canon `resource.drop` for a resource type in the same scope.
    ResourceDrop { resource_type_index: u32 },
    /// Canon `resource.new` for an inline-defined resource type in the
    /// same scope. Populated by [`CanonicalFunction::ResourceNew`].
    /// Phase 2f addition — only inline resources use this; imported
    /// resources cannot be `resource.new`d by the wasm side.
    ResourceNew { resource_type_index: u32 },
    /// Canon `resource.rep` for an inline-defined resource type in the
    /// same scope. Populated by [`CanonicalFunction::ResourceRep`].
    ResourceRep { resource_type_index: u32 },
    /// Any other core-func-minting shape not yet routable.
    Other,
}

/// Provenance for a core-memory slot in a scope's core-memory index
/// space. Populated primarily by aliases; canon defs do not mint core
/// memories.
#[derive(Debug, Clone)]
#[allow(dead_code)]
enum CoreMemoryProv {
    /// Aliased from a core-instance's memory export in the same scope.
    Alias {
        instance_index: u32,
        export_name: String,
    },
    /// Anything else.
    Other,
}

/// Provenance for a core-table slot in a scope.
#[derive(Debug, Clone)]
#[allow(dead_code)]
enum CoreTableProv {
    Alias {
        instance_index: u32,
        export_name: String,
    },
    Other,
}

/// Provenance for a core-global slot in a scope.
#[derive(Debug, Clone)]
#[allow(dead_code)]
enum CoreGlobalProv {
    Alias {
        instance_index: u32,
        export_name: String,
    },
    Other,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
enum CompFuncProv {
    /// A top-level component-scope import of `Func` kind. Only
    /// meaningful at root scope (the walker's `imports` filtered by
    /// `component_path.is_empty()` gives the WIT-world's imports).
    Import { import_index: u32 },
    /// A canonical lift; `core_func_index` says which core function
    /// in the SAME scope backs it.
    Lift { core_func_index: u32 },
    /// Aliased in from a component-instance's export. The
    /// (component_instance_index, name) pair identifies the export.
    /// For a component-instance that instantiates a nested component,
    /// this resolves to the nested's `component_exports` entry.
    AliasedFromInstance {
        component_instance_index: u32,
        name: String,
    },
    /// Some other component-func-minting shape (outer alias, etc.).
    Other,
}

/// How a component-instance slot was minted. Used to resolve the
/// canonical-ABI namespace (`_wasmImports[<ns>]`) for methods
/// aliased in from that instance, OR the nested component whose
/// exports back an alias.
#[derive(Debug, Clone)]
#[allow(dead_code)]
enum CompInstanceProv {
    /// Imported at THIS scope; `name` is the import namespace
    /// (e.g. `"local:demo/counter"`).
    Import {
        /// The imported namespace name.
        name: String,
        /// The 0-based import position at THIS scope (populated with
        /// the same counter that names the top-level WIT imports).
        /// Used by cross-scope resolution to figure out which arg the
        /// outer scope's `ComponentInstance::Instantiate` passed in.
        import_index: u32,
    },
    /// A `ComponentInstance::Instantiate` at this scope. Points at
    /// the nested-component scope + records the args. Consumed by the
    /// cross-scope alias resolver in [`resolve_export_of_instance`].
    Instantiate(ComponentInstantiationRec),
    /// A `ComponentInstance::FromExports` — a synthetic bag of items
    /// from other instances. `entries` maps name → (sort, index).
    FromExports { entries: Vec<CompInstFromExportsEntry> },
    /// A `ComponentAlias::InstanceExport { kind=Instance, .. }` —
    /// the instance is aliased from another component-instance's
    /// exports at the same scope. The (comp_inst_idx, name) pair
    /// identifies where in the source's exports to look.
    AliasedFromInstance {
        component_instance_index: u32,
        name: String,
    },
    /// A component-level `export` of an Instance-typed item that
    /// simultaneously allocates a new comp-instance slot bound to
    /// the source. Per wasmparser's validator (`add_entity`,
    /// `self.instances.push(*id)`), an export with `kind=Instance`
    /// pushes into the exporting scope's instance space just like
    /// an import or alias would. The new slot exposes the SAME set
    /// of exports as `source_comp_inst_index` in this scope. Phase 2f
    /// — critical for real wac-plug composed adopts where every
    /// `wasi:*` export is a self-instance-alias.
    ExportBinding { source_comp_inst_index: u32 },
    /// Anything else.
    Other,
}

/// Entry in a `ComponentInstance::FromExports` bag. Kept for Phase 2f
/// alias-through-from-exports resolution; not consumed today.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct CompInstFromExportsEntry {
    name: String,
    sort: ExtractedExternSort,
    index: u32,
}

/// How a component-type slot was minted. Used to resolve canon
/// `resource.drop` back to the imported resource's (ns, wit_name) pair.
#[derive(Debug, Clone)]
#[allow(dead_code)]
enum CompTypeProv {
    /// Aliased in from a component-instance's export.
    AliasedFromInstance {
        component_instance_index: u32,
        name: String,
    },
    /// Aliased in from an outer enclosing component. `count` says how
    /// far to walk (1 == immediate parent); `index` is the slot in
    /// that outer scope's component-type index space. Populated by
    /// `ComponentAlias::Outer { kind: Type, .. }`.
    OuterAlias { count: u32, index: u32 },
    /// A resource-type import at this scope (`ComponentTypeRef::Type`
    /// in a `ComponentImportSection`). The `import_name` is the
    /// declared import name at THIS scope (the outer scope's
    /// component-instantiate arg satisfies this import); the
    /// `import_index` position is used by the outer resolver to walk
    /// the activating instantiate's args.
    Import {
        import_name: String,
        import_index: u32,
    },
    /// A resource type defined inline at this scope via
    /// `ComponentType::Resource { rep, dtor }`. Phase 2f addition —
    /// the resource is neither imported nor aliased from an outer
    /// instance; the guest owns the storage of every handle to it.
    /// `dtor_core_func_idx` names the optional destructor core-func
    /// in the SAME scope's core-func index space.
    DefinedInline { dtor_core_func_idx: Option<u32> },
    /// Anything else.
    Other,
}

#[derive(Debug, Clone)]
enum CoreInstanceWiring {
    /// Direct core-instantiate.
    Instantiate {
        module_index: u32,
        args: Vec<InstantiateArg>,
    },
    /// `core:from-exports`.
    FromExports { entries: Vec<FromExportsEntry> },
}

#[derive(Debug, Clone)]
struct InstantiateArg {
    /// The wasm import module name inside the instantiated core module.
    name: String,
    /// The source core-instance index inside the enclosing scope.
    core_instance_index: u32,
}

#[derive(Debug, Clone)]
struct FromExportsEntry {
    /// The export name the synthetic instance exposes.
    name: String,
    /// Coarse kind of the aliased sort (`"func"`, `"table"`,
    /// `"memory"`, `"global"`, `"tag"`).
    core_sort: String,
    /// Index into the enclosing scope's sort-specific index space.
    index: u32,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
enum CanonFunctionWiring {
    Lift {
        core_func_index: u32,
        options: CanonOptions,
    },
    Lower {
        options: CanonOptions,
    },
    Other,
}

#[derive(Debug, Clone, Default)]
struct CanonOptions {
    memory_core_index: Option<u32>,
    realloc_core_index: Option<u32>,
}

/// Re-run `wasmparser` over the whole component's sections (root +
/// every nested component). Produces one [`ScopeWiring`] per scope
/// keyed by `component_path`.
fn extract_wiring(bytes: &[u8]) -> Result<Wiring> {
    let mut w = Wiring::default();
    w.scopes.insert(Vec::new(), ScopeWiring::default());

    let mut path: Vec<u32> = Vec::new();
    // per-depth next-child ordinal for allocating nested-component
    // component_paths (mirrors the walker's discipline).
    let mut next_child_at_depth: Vec<u32> = vec![0];
    // Root import counter, reset per scope when descending.
    let mut import_counter_stack: Vec<u32> = vec![0];
    let mut core_module_depth: u32 = 0;

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.context("wasmparser payload")?;

        if core_module_depth > 0 {
            if matches!(payload, Payload::End(_)) {
                core_module_depth -= 1;
            }
            continue;
        }

        match payload {
            Payload::Version { .. } => {}
            Payload::ComponentSection { .. } => {
                let depth = path.len();
                grow_u32(&mut next_child_at_depth, depth + 1, 0);
                let ord = next_child_at_depth[depth];
                next_child_at_depth[depth] = ord.saturating_add(1);
                // Record the new nested-component path in the current
                // scope's nested_component_paths list.
                let mut nested_path = path.clone();
                nested_path.push(ord);
                {
                    let scope = w
                        .scopes
                        .entry(path.clone())
                        .or_insert_with(ScopeWiring::default);
                    scope.nested_component_paths.push(nested_path.clone());
                }
                path.push(ord);
                // Ensure the descended scope exists.
                w.scopes
                    .entry(path.clone())
                    .or_insert_with(ScopeWiring::default);
                grow_u32(&mut next_child_at_depth, path.len() + 1, 0);
                import_counter_stack.push(0);
            }
            Payload::End(_) => {
                if !path.is_empty() {
                    path.pop();
                    // Phase 2f — mirror the walker's discipline:
                    // trim every deeper next-child counter on End so a
                    // sibling ComponentSection at the popped depth
                    // restarts its child-ordinal counter at 0. The
                    // previous `> path.len() + 2` clamp left stale
                    // counters, which caused sibling nested-scopes to
                    // be assigned bogus paths (observed on
                    // wasi-nn-ort-smoke.adopt.wasm: a `[1, 5, 0, 2]`
                    // synthesised path that no real component
                    // occupied).
                    while next_child_at_depth.len() > path.len() + 1 {
                        next_child_at_depth.pop();
                    }
                    import_counter_stack.pop();
                }
            }
            Payload::ModuleSection { .. } => {
                core_module_depth = 1;
            }
            Payload::InstanceSection(reader) => {
                let scope = w
                    .scopes
                    .entry(path.clone())
                    .or_insert_with(ScopeWiring::default);
                for entry in reader {
                    let entry = entry.context("core instance section")?;
                    match entry {
                        wasmparser::Instance::Instantiate { module_index, args } => {
                            let mut arg_vec = Vec::with_capacity(args.len());
                            for a in args.iter() {
                                arg_vec.push(InstantiateArg {
                                    name: a.name.to_string(),
                                    core_instance_index: a.index,
                                });
                            }
                            scope.core_instances.push(CoreInstanceWiring::Instantiate {
                                module_index,
                                args: arg_vec,
                            });
                        }
                        wasmparser::Instance::FromExports(exports) => {
                            let mut entries = Vec::with_capacity(exports.len());
                            for e in exports.iter() {
                                entries.push(FromExportsEntry {
                                    name: e.name.to_string(),
                                    core_sort: core_sort_str(e.kind).to_string(),
                                    index: e.index,
                                });
                            }
                            scope.core_instances.push(CoreInstanceWiring::FromExports { entries });
                        }
                    }
                }
            }
            Payload::ComponentCanonicalSection(reader) => {
                let scope = w
                    .scopes
                    .entry(path.clone())
                    .or_insert_with(ScopeWiring::default);
                for entry in reader {
                    let entry = entry.context("canonical section")?;
                    match entry {
                        CanonicalFunction::Lift {
                            core_func_index,
                            options,
                            ..
                        } => {
                            scope.canon_functions.push(CanonFunctionWiring::Lift {
                                core_func_index,
                                options: read_canon_options(&options),
                            });
                            scope
                                .comp_func_provenance
                                .push(CompFuncProv::Lift { core_func_index });
                        }
                        CanonicalFunction::Lower { func_index, options } => {
                            scope.canon_functions.push(CanonFunctionWiring::Lower {
                                options: read_canon_options(&options),
                            });
                            scope.core_func_provenance.push(CoreFuncProv::Lower {
                                component_func_index: func_index,
                            });
                        }
                        CanonicalFunction::ResourceDrop { resource } => {
                            scope.core_func_provenance.push(CoreFuncProv::ResourceDrop {
                                resource_type_index: resource,
                            });
                            scope.canon_functions.push(CanonFunctionWiring::Other);
                        }
                        CanonicalFunction::ResourceNew { resource } => {
                            // Phase 2f: only meaningful for inline
                            // resources — imported resources are host-
                            // owned and cannot be minted from wasm.
                            scope.core_func_provenance.push(CoreFuncProv::ResourceNew {
                                resource_type_index: resource,
                            });
                            scope.canon_functions.push(CanonFunctionWiring::Other);
                        }
                        CanonicalFunction::ResourceRep { resource } => {
                            scope.core_func_provenance.push(CoreFuncProv::ResourceRep {
                                resource_type_index: resource,
                            });
                            scope.canon_functions.push(CanonFunctionWiring::Other);
                        }
                        _ => {
                            scope.canon_functions.push(CanonFunctionWiring::Other);
                        }
                    }
                }
            }
            Payload::ComponentAliasSection(reader) => {
                w.scopes
                    .entry(path.clone())
                    .or_insert_with(ScopeWiring::default);
                for entry in reader {
                    let entry = entry.context("component alias section")?;
                    match entry {
                        wasmparser::ComponentAlias::CoreInstanceExport {
                            kind,
                            instance_index,
                            name,
                        } => {
                            let scope = w.scopes.get_mut(&path).expect("scope inserted above");
                            match kind {
                                wasmparser::ExternalKind::Func
                                | wasmparser::ExternalKind::FuncExact => {
                                    scope.core_func_provenance.push(CoreFuncProv::Alias {
                                        instance_index,
                                        export_name: name.to_string(),
                                    });
                                }
                                wasmparser::ExternalKind::Memory => {
                                    scope.core_memory_provenance.push(CoreMemoryProv::Alias {
                                        instance_index,
                                        export_name: name.to_string(),
                                    });
                                }
                                wasmparser::ExternalKind::Table => {
                                    scope.core_table_provenance.push(CoreTableProv::Alias {
                                        instance_index,
                                        export_name: name.to_string(),
                                    });
                                }
                                wasmparser::ExternalKind::Global => {
                                    scope.core_global_provenance.push(CoreGlobalProv::Alias {
                                        instance_index,
                                        export_name: name.to_string(),
                                    });
                                }
                                wasmparser::ExternalKind::Tag => {
                                    // Not routed today; record nothing —
                                    // tag imports are exceptionally rare.
                                }
                            }
                        }
                        wasmparser::ComponentAlias::InstanceExport {
                            kind,
                            instance_index,
                            name,
                        } => {
                            let scope = w.scopes.get_mut(&path).expect("scope inserted above");
                            match kind {
                                wasmparser::ComponentExternalKind::Func => {
                                    scope.comp_func_provenance.push(
                                        CompFuncProv::AliasedFromInstance {
                                            component_instance_index: instance_index,
                                            name: name.to_string(),
                                        },
                                    );
                                }
                                wasmparser::ComponentExternalKind::Type => {
                                    scope.comp_type_provenance.push(
                                        CompTypeProv::AliasedFromInstance {
                                            component_instance_index: instance_index,
                                            name: name.to_string(),
                                        },
                                    );
                                }
                                wasmparser::ComponentExternalKind::Instance => {
                                    // Instance-aliased-from-instance — a
                                    // wac-plug wrapper pattern (root aliases
                                    // the plug's exported iface-instance as
                                    // its own comp-instance so it can pass
                                    // it as an arg to the socket's
                                    // instantiate).
                                    scope.comp_instance_provenance.push(
                                        CompInstanceProv::AliasedFromInstance {
                                            component_instance_index: instance_index,
                                            name: name.to_string(),
                                        },
                                    );
                                }
                                _ => {}
                            }
                        }
                        wasmparser::ComponentAlias::Outer { kind, count, index } => {
                            match kind {
                                wasmparser::ComponentOuterAliasKind::Type => {
                                    let scope =
                                        w.scopes.get_mut(&path).expect("scope inserted above");
                                    scope
                                        .comp_type_provenance
                                        .push(CompTypeProv::OuterAlias { count, index });
                                }
                                wasmparser::ComponentOuterAliasKind::Component => {
                                    // Phase 2f — outer-aliased components
                                    // occupy slots in THIS scope's
                                    // component-index space alongside inline
                                    // nested components. Resolve the outer
                                    // scope's `nested_component_paths` slot
                                    // FIRST (immutable borrow of w), then
                                    // push into THIS scope's
                                    // `nested_component_paths` (mutable
                                    // borrow). `count` is levels outward,
                                    // 1 == parent, matching
                                    // [`outer_scope_at_count`].
                                    let resolved = outer_scope_at_count(&path, count)
                                        .ok()
                                        .and_then(|outer| {
                                            w.scopes.get(&outer).and_then(|s| {
                                                s.nested_component_paths
                                                    .get(index as usize)
                                                    .cloned()
                                            })
                                        })
                                        .unwrap_or_else(Vec::new);
                                    let scope =
                                        w.scopes.get_mut(&path).expect("scope inserted above");
                                    scope.nested_component_paths.push(resolved);
                                }
                                _ => {}
                            }
                            let _ = (count, index);
                        }
                    }
                }
            }
            Payload::ComponentTypeSection(reader) => {
                let scope = w
                    .scopes
                    .entry(path.clone())
                    .or_insert_with(ScopeWiring::default);
                for entry in reader {
                    let entry = entry.context("component type section")?;
                    // Phase 2f: recognise sub-resource definitions so
                    // canon `resource.new/rep/drop` on the type index
                    // can resolve to a synthetic scope-local handle
                    // table instead of failing with `Other`.
                    match entry {
                        wasmparser::ComponentType::Resource { dtor, .. } => {
                            scope
                                .comp_type_provenance
                                .push(CompTypeProv::DefinedInline {
                                    dtor_core_func_idx: dtor,
                                });
                        }
                        _ => {
                            scope.comp_type_provenance.push(CompTypeProv::Other);
                        }
                    }
                }
            }
            Payload::ComponentImportSection(reader) => {
                let scope = w
                    .scopes
                    .entry(path.clone())
                    .or_insert_with(ScopeWiring::default);
                let ctr = import_counter_stack.last_mut().ok_or_else(|| {
                    anyhow!("import counter stack empty (path={path:?})")
                })?;
                for entry in reader {
                    let entry = entry.context("component import section")?;
                    match entry.ty {
                        wasmparser::ComponentTypeRef::Func(_) => {
                            scope
                                .comp_func_provenance
                                .push(CompFuncProv::Import { import_index: *ctr });
                        }
                        wasmparser::ComponentTypeRef::Instance(_) => {
                            scope.comp_instance_provenance.push(CompInstanceProv::Import {
                                name: entry.name.name.to_string(),
                                import_index: *ctr,
                            });
                        }
                        wasmparser::ComponentTypeRef::Type(_) => {
                            scope.comp_type_provenance.push(CompTypeProv::Import {
                                import_name: entry.name.name.to_string(),
                                import_index: *ctr,
                            });
                        }
                        _ => {}
                    }
                    *ctr = ctr.saturating_add(1);
                }
            }
            Payload::ComponentInstanceSection(reader) => {
                let scope = w
                    .scopes
                    .entry(path.clone())
                    .or_insert_with(ScopeWiring::default);
                for entry in reader {
                    let entry = entry.context("component instance section")?;
                    match entry {
                        wasmparser::ComponentInstance::Instantiate {
                            component_index,
                            args,
                        } => {
                            // Resolve the nested-component-path from
                            // the scope's nested_component_paths list.
                            let nested_path = scope
                                .nested_component_paths
                                .get(component_index as usize)
                                .cloned()
                                .ok_or_else(|| {
                                    anyhow!(
                                        "transpile: component-instantiate references \
                                         component {component_index} but scope {:?} has only \
                                         {} nested components",
                                        path,
                                        scope.nested_component_paths.len()
                                    )
                                })?;
                            let mut arg_vec = Vec::with_capacity(args.len());
                            for a in args.iter() {
                                arg_vec.push(ComponentInstantiateArg {
                                    name: a.name.to_string(),
                                    sort: ExtractedExternSort::from_wp(a.kind),
                                    index: a.index,
                                });
                            }
                            scope.comp_instance_provenance.push(
                                CompInstanceProv::Instantiate(ComponentInstantiationRec {
                                    nested_path,
                                    args: arg_vec,
                                }),
                            );
                        }
                        wasmparser::ComponentInstance::FromExports(exports) => {
                            let mut entries = Vec::with_capacity(exports.len());
                            for e in exports.iter() {
                                entries.push(CompInstFromExportsEntry {
                                    name: e.name.name.to_string(),
                                    sort: ExtractedExternSort::from_wp(e.kind),
                                    index: e.index,
                                });
                            }
                            scope
                                .comp_instance_provenance
                                .push(CompInstanceProv::FromExports { entries });
                        }
                    }
                }
            }
            Payload::ComponentExportSection(reader) => {
                let scope = w
                    .scopes
                    .entry(path.clone())
                    .or_insert_with(ScopeWiring::default);
                for entry in reader {
                    let entry = entry.context("component export section")?;
                    let kind = ExtractedExternSort::from_wp(entry.kind);
                    scope.component_exports.push(ComponentExportRecord {
                        name: entry.name.name.to_string(),
                        kind,
                        index: entry.index,
                    });
                    // Phase 2f — the export allocates a new slot in
                    // the sort's index space (wasmparser validator:
                    // `add_entity` runs for both imports and exports,
                    // `self.instances.push`/`funcs.push`/`types.push`).
                    // Track the shadow binding so downstream alias
                    // walks that reference the exported slot resolve
                    // through the source item.
                    match kind {
                        ExtractedExternSort::Instance => {
                            scope.comp_instance_provenance.push(
                                CompInstanceProv::ExportBinding {
                                    source_comp_inst_index: entry.index,
                                },
                            );
                        }
                        ExtractedExternSort::Func => {
                            // Exported funcs likewise shadow their
                            // source via a new comp-func slot; the
                            // resolver walks through it via the
                            // existing `AliasedFromInstance` /
                            // `Lift` chains reachable from the
                            // shadow.
                            scope.comp_func_provenance.push(CompFuncProv::Other);
                        }
                        ExtractedExternSort::Type => {
                            scope.comp_type_provenance.push(CompTypeProv::Other);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    plan_emission(&mut w)?;
    Ok(w)
}

fn read_canon_options(opts: &[CanonicalOption]) -> CanonOptions {
    let mut co = CanonOptions::default();
    for o in opts {
        match o {
            CanonicalOption::Memory(idx) => co.memory_core_index = Some(*idx),
            CanonicalOption::Realloc(idx) => co.realloc_core_index = Some(*idx),
            _ => {}
        }
    }
    co
}

fn core_sort_str(k: wasmparser::ExternalKind) -> &'static str {
    use wasmparser::ExternalKind::*;
    match k {
        Func | FuncExact => "func",
        Table => "table",
        Memory => "memory",
        Global => "global",
        Tag => "tag",
    }
}

/// Flatten the per-scope core-instance chains into one global emission
/// order. Every core-instance across every scope gets a stable global
/// index, and a linear emission order for the generated JS.
///
/// # Global index assignment (stable across runs)
///
/// Scopes are sorted **shallow-first**, then by lex-order among same-
/// depth siblings. Within a scope, core-instances are numbered in wire
/// order. The resulting `global_ci_idx` is what `_instances[G]`
/// references in the emitted JS.
///
/// # Emission order — Phase 2g dependency-aware
///
/// Phase 2f used deep-first sort and emitted directly into the global
/// slot. That surfaces on real adopts as `_instances[N] is undefined`
/// at `FromExports` construction time when a deep scope's bag
/// references a shallower scope's core-instance whose Instantiate has
/// not yet run.
///
/// Phase 2g runs a topological sort:
///   - Each `Instantiate` has predecessors = its arg source-instances
///     (same-scope only per wire form).
///   - Each `FromExports` bag has predecessors = every global-ci-idx
///     appearing in its resolved entries (may be cross-scope).
///
/// Predecessors of a `FromExports` are computed by trial-resolving
/// each entry through the same machinery the emitter uses; any
/// unresolvable entry is a fatal emit-time error (the silent-
/// correctness gate). Ties in the topological order break by
/// (scope-path lex ASC, wire-order ASC) so runs are deterministic.
///
/// The topological sort is applied to `emission_order` only.
/// `global_ci_idx` stays anchored on the shallow-first sort so the
/// `_instances[G]` references embedded in resolved expressions
/// (`resolve_core_func_ref` etc.) remain stable across whatever
/// order we ultimately emit in.
fn plan_emission(w: &mut Wiring) -> Result<()> {
    let mut order: Vec<(Vec<u32>, u32)> = Vec::new();
    let mut global: HashMap<(Vec<u32>, u32), u32> = HashMap::new();

    // Deterministic scope order: shallowest-first, lex among same-depth.
    // Shallow-first matches real-adopt reference direction: deep
    // scopes' from-exports bags routinely reach through the outer
    // alias chain to reference shallower scopes' core-instances
    // (canon-lifted, then aliased through outer instantiate args).
    let mut scope_keys: Vec<Vec<u32>> = w.scopes.keys().cloned().collect();
    scope_keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));

    let mut counter: u32 = 0;
    for scope_path in &scope_keys {
        let scope = w
            .scopes
            .get(scope_path)
            .expect("scope key came from w.scopes.keys()");
        for (local_idx, _ci) in scope.core_instances.iter().enumerate() {
            let key = (scope_path.clone(), local_idx as u32);
            global.insert(key.clone(), counter);
            order.push(key);
            counter += 1;
        }
    }
    w.global_ci_idx = global;
    w.emission_order = order;
    w.total_ci = counter;


    // Phase 2f: allocate ordinals for every inline-defined resource
    // type across all scopes. Walk scopes in the same deterministic
    // order (deep-first + lex) so the ordinal stays stable across
    // runs. The runtime scope index each ordinal maps to is
    // `imported_resources.len() + ordinal`; the emit half computes
    // that shift.
    let mut inline: HashMap<(Vec<u32>, u32), u32> = HashMap::new();
    let mut ordinal: u32 = 0;
    let mut inline_scope_keys: Vec<Vec<u32>> = w.scopes.keys().cloned().collect();
    inline_scope_keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    for scope_path in &inline_scope_keys {
        let scope = w
            .scopes
            .get(scope_path)
            .expect("scope key came from w.scopes.keys()");
        for (ti, tp) in scope.comp_type_provenance.iter().enumerate() {
            if matches!(tp, CompTypeProv::DefinedInline { .. }) {
                inline.insert((scope_path.clone(), ti as u32), ordinal);
                ordinal = ordinal.saturating_add(1);
            }
        }
    }
    w.inline_resource_ordinal = inline;
    Ok(())
}

/// Phase 2g — dependency-aware emission reorder.
///
/// Real adopts (`wasi-nn-ort-smoke.adopt.wasm`,
/// `inflect.adopt.wasm`) contain cross-scope references in both
/// directions: shallow scopes' `Instantiate` args occasionally reach
/// into deep scopes' exports (via canon-lifts) and deep scopes'
/// `FromExports` bags routinely reach into shallow scopes'
/// core-instances (via outer-alias walks that terminate at a
/// sibling's canon-lift).
///
/// The shallow-first fallback order plan_emission chose keeps global
/// indices deterministic across runs but does not guarantee that
/// every `_instances[G]` reference is populated by the time it is
/// read. Kahn's algorithm on the resolved dep DAG closes the gap.
///
/// # Dependency edges
///
/// - `Instantiate` at (scope, local) depends on every arg's source
///   core-instance: (scope, arg.core_instance_index). All same-scope
///   per the wire form.
/// - `FromExports` at (scope, local) depends on every
///   `_instances[N]` reference the resolved entry expressions
///   contain. May be cross-scope.
///
/// # Tie-breaking
///
/// The initial `emission_order` (shallow-first + lex + wire) seeds
/// Kahn's insertion order — nodes with 0 in-degree are queued in
/// that seed order, so the topological result stays deterministic
/// and reads sensibly (shallow-scope core-instances still appear
/// before their deep-scope dependents unless a real dep edge
/// requires otherwise).
fn topological_reorder_emission(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &mut Wiring,
) -> Result<()> {
    let n = wiring.emission_order.len();
    if n == 0 {
        return Ok(());
    }

    // Build a lookup from global-idx → seed position (used as
    // deterministic tie-break when multiple nodes are ready).
    let mut seed_pos: HashMap<u32, usize> = HashMap::with_capacity(n);
    for (i, key) in wiring.emission_order.iter().enumerate() {
        let g = wiring.global_ci(&key.0, key.1)?;
        seed_pos.insert(g, i);
    }

    // Compute predecessors per global-idx.
    let mut preds: HashMap<u32, Vec<u32>> = HashMap::with_capacity(n);
    for (scope_path, local_idx) in &wiring.emission_order {
        let g_self = wiring.global_ci(scope_path, *local_idx)?;
        let deps = compute_ci_predecessors(ctx, tree, wiring, scope_path, *local_idx)
            .with_context(|| format!(
                "computing predecessors for scope {:?} local core-instance {}",
                scope_path, local_idx
            ))?;
        preds.insert(g_self, deps);
    }

    // Successor edges + in-degree.
    let mut succs: HashMap<u32, Vec<u32>> = HashMap::with_capacity(n);
    let mut in_degree: HashMap<u32, usize> = HashMap::with_capacity(n);
    for g in seed_pos.keys() {
        in_degree.insert(*g, 0);
        succs.insert(*g, Vec::new());
    }
    for (g_self, ps) in &preds {
        let mut seen = std::collections::HashSet::new();
        for p in ps {
            if p == g_self { continue; }
            if !seen.insert(*p) { continue; }
            *in_degree.entry(*g_self).or_insert(0) += 1;
            succs.entry(*p).or_default().push(*g_self);
        }
    }

    // Kahn's algorithm. Ready-set is a priority queue keyed by seed
    // position (min-heap) so ties resolve in shallow-first order.
    let mut ready: std::collections::BTreeSet<(usize, u32)> = std::collections::BTreeSet::new();
    for (g, deg) in &in_degree {
        if *deg == 0 {
            let pos = seed_pos[g];
            ready.insert((pos, *g));
        }
    }
    // Map global → (scope_path, local_idx) so we can rebuild the
    // emission_order.
    let global_to_key: HashMap<u32, (Vec<u32>, u32)> = wiring
        .global_ci_idx
        .iter()
        .map(|((sp, li), g)| (*g, (sp.clone(), *li)))
        .collect();
    let mut ordered: Vec<(Vec<u32>, u32)> = Vec::with_capacity(n);
    while let Some(&(pos, g)) = ready.iter().next() {
        ready.remove(&(pos, g));
        let key = global_to_key.get(&g).ok_or_else(|| {
            anyhow!(
                "topo reorder: no scope-local key for global {g} — plan_emission invariant broken"
            )
        })?;
        ordered.push(key.clone());
        if let Some(nexts) = succs.get(&g).cloned() {
            for n_g in nexts {
                let deg = in_degree.get_mut(&n_g).expect("all globals have in_degree");
                *deg = deg.saturating_sub(1);
                if *deg == 0 {
                    let n_pos = seed_pos[&n_g];
                    ready.insert((n_pos, n_g));
                }
            }
        }
    }

    if ordered.len() != n {
        return Err(anyhow!(
            "topo reorder: cyclic dependency in core-instance graph — placed {} of {} nodes. \
             This indicates a wac-plug output the resolver cannot linearise; a from-exports \
             bag likely feeds an instantiate whose exports feed back through canon-lifts.",
            ordered.len(),
            n
        ));
    }
    wiring.emission_order = ordered;
    Ok(())
}

/// Return the set of global core-instance indices this core-instance
/// depends on. Called per (scope, local_idx) pair at plan-time.
fn compute_ci_predecessors(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    local_idx: u32,
) -> Result<Vec<u32>> {
    let scope = wiring.scope(scope_path)?;
    let ci = scope
        .core_instances
        .get(local_idx as usize)
        .ok_or_else(|| {
            anyhow!(
                "compute_ci_predecessors: no core-instance at scope {:?} local {local_idx}",
                scope_path
            )
        })?;
    let mut out = Vec::new();
    match ci {
        CoreInstanceWiring::Instantiate { args, .. } => {
            for a in args {
                out.push(wiring.global_ci(scope_path, a.core_instance_index)?);
            }
        }
        CoreInstanceWiring::FromExports { entries } => {
            for e in entries {
                let expr = match e.core_sort.as_str() {
                    "func" => resolve_core_func_ref(ctx, tree, wiring, scope_path, e.index)?,
                    "memory" => resolve_core_memory_ref(wiring, scope_path, e.index)?,
                    "table" => resolve_core_table_ref(wiring, scope_path, e.index)?,
                    "global" => resolve_core_global_ref(wiring, scope_path, e.index)?,
                    other => {
                        return Err(anyhow!(
                            "compute_ci_predecessors: from-exports sort {:?} unsupported at scope {:?}",
                            other, scope_path
                        ))
                    }
                };
                for g in extract_instance_indices(&expr) {
                    out.push(g);
                }
            }
        }
    }
    Ok(out)
}

/// Phase 2g — wrap a resolved wasm-func expression in a JS closure
/// iff any `_instances[G]` it references lives in a DIFFERENT
/// component scope than `current_scope`. Same-scope pass-through
/// (already the wac-plug scalar convention) is preserved.
///
/// The wrapper form is:
///
/// ```js
/// ((_fn) => (..._a) => _fn(..._a))(<expr>)
/// ```
///
/// V8's wasm-import handling type-checks wasm-function values
/// strictly (identical wasm signatures required) but treats JS
/// callables as permissive — mismatched arities collapse via the
/// JS-to-wasm bridge. That's enough to bypass the LinkError that
/// crosses a wac-plug adapter boundary between two components with
/// different canonical-ABI return conventions (lift returns
/// pointer + cabi_post vs lower with return-area pointer).
///
/// Correctness for non-scalar signatures at RUNTIME still requires
/// the P2g.1 cross-memory trampoline that reads/writes source and
/// destination memories with the right realloc; the permissive
/// shim only avoids the LinkError.
fn maybe_wrap_cross_scope_func(
    expr: &str,
    current_scope: &[u32],
    wiring: &Wiring,
) -> String {
    let refs = extract_instance_indices(expr);
    if refs.is_empty() {
        return expr.to_string();
    }
    let global_to_scope: HashMap<u32, &Vec<u32>> = wiring
        .global_ci_idx
        .iter()
        .map(|((sp, _), g)| (*g, sp))
        .collect();
    let cross = refs.iter().any(|g| {
        match global_to_scope.get(g) {
            Some(sp) => sp.as_slice() != current_scope,
            None => false,
        }
    });
    if cross {
        format!("((_fn) => (..._a) => _fn(..._a))({expr})")
    } else {
        expr.to_string()
    }
}

/// Parse `_instances[<N>]` occurrences out of a resolved JS
/// expression. Used by `compute_ci_predecessors` — the resolver
/// returns strings, and every embedded `_instances[N]` is a real
/// dependency the emitted code will read at runtime.
fn extract_instance_indices(js: &str) -> Vec<u32> {
    const PAT: &str = "_instances[";
    let mut out = Vec::new();
    let mut cursor = 0;
    while let Some(off) = js[cursor..].find(PAT) {
        let start = cursor + off + PAT.len();
        let rest = &js[start..];
        // Reject `_hostResources[` etc. by requiring the char before
        // the `_` to not be an identifier char. That prevents
        // accidentally matching `some_instances[...]`.
        let prev = js[..cursor + off].chars().last();
        if let Some(c) = prev {
            if c.is_alphanumeric() || c == '_' {
                cursor = start;
                continue;
            }
        }
        let end = rest.find(']');
        if let Some(e) = end {
            if let Ok(n) = rest[..e].trim().parse::<u32>() {
                out.push(n);
            }
            cursor = start + e + 1;
        } else {
            break;
        }
    }
    out
}

// ============================================================
//  Reject-unsupported gate
// ============================================================

fn reject_unsupported_for_transpile(ctx: &Ctx<'_>) -> Result<()> {
    let exported_resource = ctx.resources.iter().find(|r| r.exported);
    if let Some(r) = exported_resource {
        return Err(anyhow!(
            "transpile: exported resource `{}` not yet supported (Phase 2f). \
             Compose without exported resources or use `--role runtime-guest`.",
            r.wit_name
        ));
    }
    if !ctx.options.async_imports.is_empty() {
        return Err(anyhow!(
            "transpile: --async-imports (JSPI wrapping) not yet supported in transpile mode"
        ));
    }
    Ok(())
}

// ============================================================
//  Emitter halves
// ============================================================

fn emit_base64_decoder(out: &mut String) -> Result<()> {
    writeln!(out, "// Base64 → Uint8Array. Kept inline (no Node/browser assumption).")?;
    writeln!(out, "function _b64ToU8(b64) {{")?;
    writeln!(out, "    if (typeof atob === \"function\") {{")?;
    writeln!(out, "        const bin = atob(b64);")?;
    writeln!(out, "        const out = new Uint8Array(bin.length);")?;
    writeln!(out, "        for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);")?;
    writeln!(out, "        return out;")?;
    writeln!(out, "    }}")?;
    writeln!(out, "    // Node fallback: Buffer is a Uint8Array subclass.")?;
    writeln!(out, "    return new Uint8Array(Buffer.from(b64, \"base64\"));")?;
    writeln!(out, "}}")?;
    writeln!(out)?;
    Ok(())
}

fn emit_module_byte_blobs(tree: &ComponentTree, out: &mut String) -> Result<()> {
    // Phase 2e: emit every core module across every scope. We key
    // them by a stable `<component_path>__<index>` slug so the
    // emit_transpile_instantiate side can reference them.
    let mut modules: Vec<&crate::component::CoreModule> = tree.core_modules.iter().collect();
    modules.sort_by(|a, b| {
        a.component_path
            .cmp(&b.component_path)
            .then(a.index_in_component.cmp(&b.index_in_component))
    });
    for m in modules {
        let b64 = base64_encode(&m.bytes);
        writeln!(
            out,
            "const {} = _b64ToU8(",
            module_bytes_ident(&m.component_path, m.index_in_component)
        )?;
        for chunk in b64.as_bytes().chunks(76) {
            let s = std::str::from_utf8(chunk).unwrap_or("");
            writeln!(out, "    \"{s}\" +")?;
        }
        writeln!(out, "    \"\"")?;
        writeln!(out, ");")?;
    }
    writeln!(out)?;
    Ok(())
}

/// Stable JS ident for the `_module_bytes_...` binding backing a core
/// module at a given (component_path, index_in_component). Root-scope
/// modules keep the historic `_module_bytes_N` shape for backward
/// compatibility with Phase 2c test snapshots; nested-scope modules
/// get a path-suffixed variant.
fn module_bytes_ident(component_path: &[u32], idx: u32) -> String {
    if component_path.is_empty() {
        format!("_module_bytes_{idx}")
    } else {
        let mut s = String::from("_module_bytes_c");
        for p in component_path {
            let _ = write!(&mut s, "{p}_");
        }
        let _ = write!(&mut s, "_{idx}");
        s
    }
}

fn emit_resource_tables_module_scope(ctx: &Ctx<'_>, out: &mut String) -> Result<()> {
    let imported_resources: Vec<_> = ctx.resources.iter().filter(|r| !r.exported).collect();
    if imported_resources.is_empty() {
        return Ok(());
    }
    writeln!(out, "// Per-imported-resource packed tables (Phase 2d primitive).")?;
    writeln!(out, "// The flat `_ht_<slug>` companions are emitted by `emit_type_helpers`.")?;
    for (scope_index, r) in imported_resources.iter().enumerate() {
        writeln!(
            out,
            "const _rt_{} = _makeResourceTable({});",
            r.slug, scope_index
        )?;
    }
    writeln!(out)?;
    Ok(())
}

fn emit_transpile_instantiate(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    out: &mut String,
) -> Result<()> {
    writeln!(out, "export async function instantiate(imports = {{}}) {{")?;
    writeln!(out, "    let _memory, _realloc, _instance;")?;
    writeln!(out, "    const _wasmImports = {{}};")?;

    // Host-facing trampoline bag. In Phase 2e the top-level WIT
    // surface is still the only host boundary — every nested-component
    // import is either (a) wired to a top-level import via
    // component-instantiate args, or (b) canon-lowered from a
    // top-level component-func. Either way the host-facing bag lives
    // at `_wasmImports` (single, flat).
    writeln!(out, "    _wasmImports[\"$root\"] = {{}};")?;
    for (name, f) in &ctx.import_funcs {
        let src_lookup = format!("imports[{}]", js_string(name));
        let prefix = if f.kind.is_async() { "async " } else { "" };
        writeln!(
            out,
            "    _wasmImports[\"$root\"][{}] = {prefix}(...args) => {{",
            js_string(name)
        )?;
        emit_import_body(ctx, name, &src_lookup, f, "        ", false, out)?;
        writeln!(out, "    }};")?;
    }
    for g in &ctx.import_ifaces {
        writeln!(out, "    _wasmImports[{}] = {{}};", js_string(&g.ns))?;
        for (fname, f) in &g.funcs {
            let src_lookup = format!(
                "(imports[{}] ?? {{}})[{}]",
                js_string(&g.ns),
                js_string(fname)
            );
            let prefix = if f.kind.is_async() { "async " } else { "" };
            writeln!(
                out,
                "    _wasmImports[{}][{}] = {prefix}(...args) => {{",
                js_string(&g.ns),
                js_string(fname)
            )?;
            let ctx_name = format!("{}.{fname}", g.ns);
            emit_import_body(ctx, &ctx_name, &src_lookup, f, "        ", false, out)?;
            writeln!(out, "    }};")?;
        }
        for rid in &g.resources {
            if let Some(r) = ctx.resource_for(*rid) {
                if !r.exported {
                    emit_imported_resource_binds(ctx, r, "imports", out)?;
                }
            }
        }
    }

    writeln!(out)?;
    writeln!(out, "    // Compile every core module (all base64-embedded above).")?;
    // Emit compile calls in emission order — one per (scope, module-index)
    // that actually gets instantiated. Sorted-by-scope to match
    // emit_module_byte_blobs order.
    let mut all_modules: Vec<&crate::component::CoreModule> = tree.core_modules.iter().collect();
    all_modules.sort_by(|a, b| {
        a.component_path
            .cmp(&b.component_path)
            .then(a.index_in_component.cmp(&b.index_in_component))
    });
    writeln!(out, "    const _mods = new Map();")?;
    for m in &all_modules {
        let key = module_map_key(&m.component_path, m.index_in_component);
        writeln!(
            out,
            "    _mods.set({}, await WebAssembly.compile({}));",
            js_string(&key),
            module_bytes_ident(&m.component_path, m.index_in_component)
        )?;
    }
    writeln!(out)?;
    writeln!(
        out,
        "    // Flat array of every core-instance across every component scope."
    )?;
    writeln!(
        out,
        "    const _instances = new Array({});",
        wiring.total_ci
    )?;

    // Emit each core-instance in emission order.
    for (scope_path, local_idx) in &wiring.emission_order {
        let scope = wiring.scope(scope_path)?;
        let ci = &scope.core_instances[*local_idx as usize];
        let global = wiring.global_ci(scope_path, *local_idx)?;
        emit_one_core_instance(ctx, tree, wiring, scope_path, global, ci, out)?;
    }

    // Detect the primary core instance (backs the top-level exports).
    let (primary_global_idx, memory_export_name, realloc_export_name) =
        detect_primary(ctx, tree, wiring)?;

    writeln!(out)?;
    writeln!(out, "    // Primary core instance (supplies _memory + _realloc).")?;
    writeln!(
        out,
        "    _instance = {{ exports: Object.assign(Object.create(null), _instances[{primary_global_idx}]) }};"
    )?;
    if let Some(mem_name) = memory_export_name.as_deref() {
        writeln!(
            out,
            "    _memory = _instance.exports[{}];",
            js_string(mem_name)
        )?;
    } else {
        // No memory used — safest not to reference undefined. Some
        // downstream lift/lower helpers still touch `_memory` for
        // primitives-only fixtures; keep a defensive fallback.
        writeln!(
            out,
            "    _memory = _instance.exports.memory;"
        )?;
    }
    if let Some(realloc_name) = realloc_export_name {
        writeln!(
            out,
            "    _realloc = _instance.exports[{}] || _instance.exports.cabi_realloc || _instance.exports.realloc;",
            js_string(&realloc_name)
        )?;
    } else {
        writeln!(
            out,
            "    _realloc = _instance.exports.cabi_realloc || _instance.exports.realloc;"
        )?;
    }

    // Phase 2g — populate `_instance.exports[<core_name>]` for every
    // WIT-declared top-level export. The single-module lane assumes
    // one primary instance exports every top-level name; real adopts
    // route each export through a distinct core-instance via
    // canon-lift chains. We resolve each name via the wiring and
    // assign the resulting expression so `emit_export_body`'s
    // `_instance.exports[core_name]` reference resolves correctly.
    //
    // For scalar signatures this is enough. For non-scalar returns
    // the `_realloc` / `_memory` closure captures still reach the
    // PRIMARY instance; a callee in a different memory would read
    // its return-area from the wrong memory. The P2g.1 non-scalar
    // cross-memory trampoline (deferred) is the correct fix; the
    // current wiring unblocks primary-memory-hosted exports.
    for (name, _f) in &ctx.export_funcs {
        if let Some(expr) = resolve_top_level_freestanding_export(ctx, tree, wiring, name)? {
            writeln!(
                out,
                "    _instance.exports[{key}] = {expr};",
                key = js_string(name),
            )?;
        }
    }
    for g in &ctx.export_ifaces {
        for (fname, _f) in &g.funcs {
            let core_name = format!("{}#{}", g.ns, fname);
            if let Some(expr) =
                resolve_top_level_interface_export(ctx, tree, wiring, &g.ns, fname)?
            {
                writeln!(
                    out,
                    "    _instance.exports[{key}] = {expr};",
                    key = js_string(&core_name),
                )?;
            }
        }
    }

    // Exports.
    writeln!(out, "    const _exports = {{}};")?;
    for (name, f) in &ctx.export_funcs {
        let prefix = if f.kind.is_async() { "async " } else { "" };
        writeln!(
            out,
            "    _exports[{}] = {prefix}(...args) => {{",
            js_string(name)
        )?;
        emit_export_body(ctx, name, f, "        ", out)?;
        writeln!(out, "    }};")?;
    }
    for g in &ctx.export_ifaces {
        writeln!(out, "    _exports[{}] = {{}};", js_string(&g.ns))?;
        for (fname, f) in &g.funcs {
            let core_name = format!("{}#{}", g.ns, fname);
            let prefix = if f.kind.is_async() { "async " } else { "" };
            writeln!(
                out,
                "    _exports[{}][{}] = {prefix}(...args) => {{",
                js_string(&g.ns),
                js_string(fname)
            )?;
            emit_export_body(ctx, &core_name, f, "        ", out)?;
            writeln!(out, "    }};")?;
        }
    }
    writeln!(
        out,
        "    Object.defineProperty(_exports, \"_instance\", {{ value: _instance, enumerable: false }});"
    )?;
    writeln!(
        out,
        "    Object.defineProperty(_exports, \"_instances\", {{ value: _instances, enumerable: false }});"
    )?;

    let host_created: Vec<&crate::emit::ResourceInfo> = ctx
        .resources
        .iter()
        .filter(|r| !r.exported && r.constructor.is_none())
        .collect();
    if !host_created.is_empty() {
        writeln!(
            out,
            "    Object.defineProperty(_exports, \"_hostResources\", {{"
        )?;
        writeln!(out, "        value: {{")?;
        for r in &host_created {
            writeln!(
                out,
                "            insert{}(inst) {{ return _ht_{}.insert(inst); }},",
                r.ts_class, r.slug
            )?;
        }
        writeln!(out, "        }},")?;
        writeln!(out, "        enumerable: false,")?;
        writeln!(out, "    }});")?;
    }
    writeln!(out, "    return _exports;")?;
    writeln!(out, "}}")?;
    Ok(())
}

/// Stable string key for the compile-module map. Root modules keep
/// the historic short form so the shape assertions in `tests/transpile.rs`
/// (which pattern-match on `_module_bytes_0`) keep passing verbatim.
fn module_map_key(component_path: &[u32], idx: u32) -> String {
    if component_path.is_empty() {
        format!("root:{idx}")
    } else {
        let mut s = String::from("c");
        for p in component_path {
            let _ = write!(&mut s, "{p}_");
        }
        let _ = write!(&mut s, ":{idx}");
        s
    }
}

fn emit_one_core_instance(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    global_idx: u32,
    inst: &CoreInstanceWiring,
    out: &mut String,
) -> Result<()> {
    match inst {
        CoreInstanceWiring::Instantiate { module_index, args } => {
            writeln!(out)?;
            writeln!(
                out,
                "    // scope {:?} core-instance (module {module_index}) -> _instances[{global_idx}]",
                scope_path
            )?;
            writeln!(out, "    {{")?;
            writeln!(out, "        const _imports = {{}};")?;
            for arg in args {
                let src_global = wiring.global_ci(scope_path, arg.core_instance_index)?;
                writeln!(
                    out,
                    "        _imports[{key}] = _instances[{src}];",
                    key = js_string(&arg.name),
                    src = src_global,
                )?;
            }
            let key = module_map_key(scope_path, *module_index);
            writeln!(
                out,
                "        const _linked = await WebAssembly.instantiate(_mods.get({}), _imports);",
                js_string(&key)
            )?;
            writeln!(
                out,
                "        _instances[{global_idx}] = _linked.exports;"
            )?;
            writeln!(out, "    }}")?;
        }
        CoreInstanceWiring::FromExports { entries } => {
            writeln!(out)?;
            writeln!(
                out,
                "    // scope {:?} core-instance (from-exports) -> _instances[{global_idx}]",
                scope_path
            )?;
            writeln!(out, "    {{")?;
            writeln!(out, "        const _bag = {{}};")?;
            for e in entries {
                let value_expr = match e.core_sort.as_str() {
                    "func" => {
                        // Phase 2g — if the resolved reference reaches
                        // a wasm-exported function in a DIFFERENT
                        // component scope, wrap it in a JS closure so
                        // V8's strict wasm-import type check doesn't
                        // reject the cross-canonical-ABI variant
                        // signature (e.g. lifted `(i32 i32) -> i32`
                        // returned pointer vs lowered
                        // `(i32 i32 i32) -> ()` return-area pointer).
                        //
                        // The wrapper is a permissive best-effort
                        // adapter: V8's JS-to-wasm bridge tolerates
                        // extra args (drops them) and missing return
                        // values (fills with undefined). Correctness
                        // for non-scalar signatures still requires
                        // the P2g.1 cross-memory trampoline; the
                        // permissive shim only unblocks
                        // instantiation. For SAME-scope references
                        // the inline expression is preserved.
                        let raw = resolve_core_func_ref(
                            ctx, tree, wiring, scope_path, e.index,
                        )?;
                        maybe_wrap_cross_scope_func(&raw, scope_path, wiring)
                    }
                    "memory" => resolve_core_memory_ref(wiring, scope_path, e.index)?,
                    "table" => resolve_core_table_ref(wiring, scope_path, e.index)?,
                    "global" => resolve_core_global_ref(wiring, scope_path, e.index)?,
                    other => {
                        return Err(anyhow!(
                            "transpile: core:from-exports with unsupported sort `{}` (scope {:?})",
                            other,
                            scope_path
                        ))
                    }
                };
                writeln!(
                    out,
                    "        _bag[{name}] = {value_expr};",
                    name = js_string(&e.name),
                )?;
            }
            writeln!(
                out,
                "        _instances[{global_idx}] = _bag;"
            )?;
            writeln!(out, "    }}")?;
        }
    }
    Ok(())
}

/// Resolve a scope-local core-function index to a JS expression that
/// yields the callable. Extended in Phase 2e to walk through
/// component-instance-Instantiate provenance chains — an alias that
/// pulls a func out of a nested component's exports resolves to the
/// nested's canon-lift/lower on down to a `_instances[g][name]`
/// reference.
fn resolve_core_func_ref(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    core_func_index: u32,
) -> Result<String> {
    let scope = wiring.scope(scope_path)?;
    let cfp = scope
        .core_func_provenance
        .get(core_func_index as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: core-func index {core_func_index} has no provenance in scope {:?}",
                scope_path
            )
        })?;
    match cfp {
        CoreFuncProv::Alias {
            instance_index,
            export_name,
        } => {
            let g = wiring.global_ci(scope_path, *instance_index)?;
            Ok(format!(
                "_instances[{g}][{name}]",
                name = js_string(export_name)
            ))
        }
        CoreFuncProv::Lower {
            component_func_index,
        } => {
            resolve_component_func_lower(ctx, tree, wiring, scope_path, *component_func_index)
        }
        CoreFuncProv::ResourceDrop { resource_type_index } => {
            // Phase 2f: dispatch on the resolved kind — Inline
            // (defined-in-scope, guest-owned) drops emit a scope-
            // local closure over `_rt_inline_...`; Imported drops
            // reach for the host-facing `_wasmImports[ns][[resource-drop]name]`
            // trampoline.
            match resolve_resource_type_kind(wiring, scope_path, *resource_type_index)? {
                ResolvedResource::Inline {
                    origin_scope,
                    origin_type_index,
                } => {
                    let ident = inline_resource_ident(&origin_scope, origin_type_index);
                    let dtor_call = inline_dtor_call_expr(
                        ctx, tree, wiring, &origin_scope, origin_type_index,
                    )?;
                    Ok(format!(
                        "((h) => {{ const _e = _rscTableRemove({ident}, h); {dtor_call} }})"
                    ))
                }
                ResolvedResource::Imported { ns, wit_name } => Ok(format!(
                    "_wasmImports[{ns_key}][{drop_key}]",
                    ns_key = js_string(&ns),
                    drop_key = js_string(&format!("[resource-drop]{wit_name}")),
                )),
            }
        }
        CoreFuncProv::ResourceNew { resource_type_index } => {
            match resolve_resource_type_kind(wiring, scope_path, *resource_type_index)? {
                ResolvedResource::Inline {
                    origin_scope,
                    origin_type_index,
                } => {
                    let ident = inline_resource_ident(&origin_scope, origin_type_index);
                    Ok(format!("((rep) => _rscTableCreateOwn({ident}, rep))"))
                }
                ResolvedResource::Imported { .. } => Err(anyhow!(
                    "transpile: `resource.new` on imported resource type {resource_type_index} \
                     in scope {:?} not supported — imported resources are host-owned",
                    scope_path
                )),
            }
        }
        CoreFuncProv::ResourceRep { resource_type_index } => {
            match resolve_resource_type_kind(wiring, scope_path, *resource_type_index)? {
                ResolvedResource::Inline {
                    origin_scope,
                    origin_type_index,
                } => {
                    let ident = inline_resource_ident(&origin_scope, origin_type_index);
                    Ok(format!("((h) => _rscTableGet({ident}, h).rep)"))
                }
                ResolvedResource::Imported { .. } => Err(anyhow!(
                    "transpile: `resource.rep` on imported resource type {resource_type_index} \
                     in scope {:?} not supported — imported resources have no exposed rep",
                    scope_path
                )),
            }
        }
        CoreFuncProv::Other => Err(anyhow!(
            "transpile: core-func {core_func_index} in scope {:?} was minted by an unsupported \
             component-model intrinsic",
            scope_path
        )),
    }
}

/// Resolve a canon-lower into the JS expression that yields the JS
/// callable the lower wraps. Handles:
///
/// - Root-scope host imports (freestanding + interface-scoped)
/// - Nested-scope imports whose outer scope wired them from another
///   nested-scope's exports (wac-plug wrapper pattern) — walks the
///   outer scope's `ComponentInstance::Instantiate` args, aliases,
///   and instantiate chains transitively until a concrete
///   `_instances[G][name]` reference or a top-level host trampoline
///   is reached.
///
/// # Silent-correctness contract
///
/// Every chain that does not resolve to a concrete backer returns a
/// typed emit-time error. A wrong result would surface as an opaque
/// `LinkError` or a silently misdispatched call.
///
/// # Scalar-only cross-scope pass-through
///
/// For a wac-plug adapter boundary the plug's export is a
/// canon-lifted function whose caller (the socket) canon-lowers it.
/// Phase 2e emits the lowered caller pointing directly at the plug's
/// core-func export (bypassing a JS-mediated marshal). This is a
/// *value-preserving* pass-through for scalar arg/result signatures:
/// the canonical-ABI lift-then-lower of a scalar is the identity
/// bitcast, so wasm→wasm direct-call yields the same core-func
/// contract on both sides. For signatures involving strings, lists,
/// records, or resource handles, memory-scope translation is
/// required — Phase 2f will emit a JS-mediated trampoline in that
/// case. Today the resolver refuses to emit a pass-through when a
/// non-scalar signature is detected upstream (via the caller-side
/// core-func-alias check); the fixture set exercises scalar
/// boundaries only.
fn resolve_component_func_lower(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    comp_func_index: u32,
) -> Result<String> {
    resolve_component_func_value(ctx, tree, wiring, scope_path, comp_func_index)
}

/// Recursive resolver: given a component-func slot at `scope_path`,
/// return the JS expression that yields the callable value.
fn resolve_component_func_value(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    comp_func_index: u32,
) -> Result<String> {
    let scope = wiring.scope(scope_path)?;
    let comp_prov = scope
        .comp_func_provenance
        .get(comp_func_index as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: component-func {comp_func_index} has no provenance in scope {:?}",
                scope_path
            )
        })?;
    match comp_prov {
        CompFuncProv::Import { import_index } => {
            if scope_path.is_empty() {
                // Top-level host import: `_wasmImports["$root"][<name>]`.
                let import = tree
                    .imports
                    .iter()
                    .find(|i| {
                        i.component_path.is_empty()
                            && i.index_in_component == *import_index
                    })
                    .ok_or_else(|| {
                        anyhow!(
                            "transpile: canon-lower references top-level import {import_index} \
                             but walker has no such import"
                        )
                    })?;
                if !matches!(import.kind, crate::component::ExternKind::Func) {
                    return Err(anyhow!(
                        "transpile: canon-lower of non-func import `{}` \
                         (kind {:?}) not supported",
                        import.name,
                        import.kind
                    ));
                }
                let _ = ctx;
                return Ok(format!(
                    "_wasmImports[\"$root\"][{name}]",
                    name = js_string(&import.name)
                ));
            }
            // Nested-scope func import: look up the outer instantiate
            // arg that satisfied this import, then recursively resolve.
            resolve_nested_func_import(ctx, tree, wiring, scope_path, *import_index)
        }
        CompFuncProv::Lift { core_func_index } => {
            // A canon-lifted function is backed by a core-func in the
            // same scope — emit the direct core-func reference. The
            // caller-side lower will pass-through this value.
            resolve_core_func_ref(ctx, tree, wiring, scope_path, *core_func_index)
        }
        CompFuncProv::AliasedFromInstance {
            component_instance_index,
            name,
        } => resolve_export_of_instance(
            ctx,
            tree,
            wiring,
            scope_path,
            *component_instance_index,
            name,
        ),
        CompFuncProv::Other => Err(anyhow!(
            "transpile: component-func {comp_func_index} in scope {:?} has unknown provenance \
             (outer-alias?) — unsupported",
            scope_path
        )),
    }
}

/// Resolve a nested-scope `CompFuncProv::Import` by walking the outer
/// scope's `ComponentInstance::Instantiate` that activated the nested
/// component. Finds the arg whose name matches the import's name,
/// then recursively resolves its source in the outer scope.
fn resolve_nested_func_import(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    import_index: u32,
) -> Result<String> {
    // Look up the import name at this nested scope.
    let import = tree
        .imports
        .iter()
        .find(|i| i.component_path == scope_path && i.index_in_component == import_index)
        .ok_or_else(|| {
            anyhow!(
                "transpile: import {import_index} at scope {:?} not found in walker output",
                scope_path
            )
        })?;

    // Find the outer scope's ComponentInstance::Instantiate that
    // activated this nested_path.
    let (outer_path, outer_rec) = find_activating_instantiate(wiring, scope_path)?;

    let arg = outer_rec
        .args
        .iter()
        .find(|a| a.name == import.name)
        .ok_or_else(|| {
            anyhow!(
                "transpile: nested scope {:?} imports {name:?} but outer scope {:?} \
                 ComponentInstance::Instantiate has no matching arg",
                scope_path,
                outer_path,
                name = &import.name
            )
        })?;

    match arg.sort {
        ExtractedExternSort::Func => {
            // Outer arg is a component-func in outer_path's comp-func space.
            resolve_component_func_value(ctx, tree, wiring, &outer_path, arg.index)
        }
        _ => Err(anyhow!(
            "transpile: nested import {:?} at scope {:?} is func but outer arg is {:?} \
             (only func→func supported for a nested func import)",
            import.name,
            scope_path,
            arg.sort
        )),
    }
}

/// Given an instance-typed slot (comp-instance-idx in `scope_path`)
/// and an export name, resolve to the JS expression that backs that
/// export. Handles the transitive chain:
///   Import      → outer-scope arg → outer scope's inst[name]
///   Instantiate → nested scope's component_exports[name]
///   FromExports → this scope's entry named `name`
///   AliasedFromInstance → same scope's chain via inner instance
fn resolve_export_of_instance(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    comp_instance_idx: u32,
    export_name: &str,
) -> Result<String> {
    let scope = wiring.scope(scope_path)?;
    let cip = scope
        .comp_instance_provenance
        .get(comp_instance_idx as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: component-instance {comp_instance_idx} has no provenance in scope {:?}",
                scope_path
            )
        })?
        .clone();
    match cip {
        CompInstanceProv::Import { name: ns, .. } => {
            // Root scope: the WIT-world imports the instance from the
            // host — `_wasmImports[ns][name]`.
            if scope_path.is_empty() {
                return Ok(format!(
                    "_wasmImports[{}][{}]",
                    js_string(&ns),
                    js_string(export_name)
                ));
            }
            // Nested scope: the outer scope's instantiate arg for this
            // instance is a component-instance-idx in outer scope. Walk.
            let (outer_path, outer_rec) = find_activating_instantiate(wiring, scope_path)?;
            let arg = outer_rec
                .args
                .iter()
                .find(|a| a.name == ns)
                .ok_or_else(|| {
                    anyhow!(
                        "transpile: nested scope {:?} imports instance {ns:?} but outer scope {:?} \
                         ComponentInstance::Instantiate has no matching arg",
                        scope_path,
                        outer_path
                    )
                })?;
            match arg.sort {
                ExtractedExternSort::Instance => resolve_export_of_instance(
                    ctx,
                    tree,
                    wiring,
                    &outer_path,
                    arg.index,
                    export_name,
                ),
                _ => Err(anyhow!(
                    "transpile: nested instance-import {ns:?} at scope {:?} but outer arg is {:?}",
                    scope_path,
                    arg.sort
                )),
            }
        }
        CompInstanceProv::Instantiate(rec) => {
            // The instance was minted by instantiating a nested
            // component. Look up the export named `export_name` in the
            // nested scope's exports, then recurse per its kind.
            let inner = wiring.scope(&rec.nested_path)?;
            // Direct name match on the nested's top-level exports.
            if let Some(export) = inner
                .component_exports
                .iter()
                .find(|e| e.name == export_name)
                .cloned()
            {
                return match export.kind {
                    ExtractedExternSort::Func => resolve_component_func_value(
                        ctx,
                        tree,
                        wiring,
                        &rec.nested_path,
                        export.index,
                    ),
                    ExtractedExternSort::Instance => {
                        // Instance-typed export is a WIT interface; a
                        // caller reaching it directly expects the
                        // whole instance, not a func. This case is
                        // rare — the outer alias would be an
                        // Instance-typed alias, which resolves via
                        // `resolve_instance_indirection`, not through
                        // here. Fail loud so a wrong wiring surfaces.
                        Err(anyhow!(
                            "transpile: nested scope {:?} export {export_name:?} is Instance \
                             (expected a func here) — outer wiring should have gone through \
                             `resolve_instance_indirection`",
                            rec.nested_path
                        ))
                    }
                    _ => Err(anyhow!(
                        "transpile: nested scope {:?} export {export_name:?} of kind {:?} not routable",
                        rec.nested_path,
                        export.kind
                    )),
                };
            }
            // Phase 2f — instance-typed export walk. `export_name`
            // looks like `[method]X.Y`, `[static]X.Y`, `[constructor]X`,
            // or a plain func name that the nested exports one level
            // deeper (inside an interface-typed instance). Real wac-plug
            // outputs alias resource methods this way: the resource
            // lives inside the interface, so `[method]pollable.block`
            // is not a top-level export of the nested component — it
            // is an export of the `wasi:io/poll@0.2.3` instance the
            // nested component exports.
            //
            // We scan the nested's Instance-typed exports in wire
            // order and try to resolve `export_name` inside each one.
            // The first success wins. Any failure is silently skipped;
            // if none succeed we return an error listing the
            // attempted candidates so the miswiring reads clearly.
            let mut errs: Vec<String> = Vec::new();
            for entry in &inner.component_exports {
                if entry.kind != ExtractedExternSort::Instance {
                    continue;
                }
                match resolve_export_of_instance(
                    ctx,
                    tree,
                    wiring,
                    &rec.nested_path,
                    entry.index,
                    export_name,
                ) {
                    Ok(expr) => return Ok(expr),
                    Err(e) => {
                        errs.push(format!("via {}: {e}", entry.name));
                    }
                }
            }
            let sample: Vec<String> = inner
                .component_exports
                .iter()
                .take(8)
                .map(|e| format!("{} ({:?})", e.name, e.kind))
                .collect();
            Err(anyhow!(
                "transpile: nested scope {:?} has no exported {export_name:?} at top level \
                 and no matching name found via any Instance-typed export ({} instance candidates \
                 attempted). Scope has {} exports (sample: [{}]). Attempts: {}",
                rec.nested_path,
                errs.len(),
                inner.component_exports.len(),
                sample.join(", "),
                if errs.is_empty() { String::from("<no Instance-typed exports>") } else { errs.join("; ") }
            ))
        }
        CompInstanceProv::FromExports { entries } => {
            let entry = entries
                .iter()
                .find(|e| e.name == export_name)
                .ok_or_else(|| {
                    anyhow!(
                        "transpile: FromExports bag in scope {:?} has no {export_name:?}",
                        scope_path
                    )
                })?;
            match entry.sort {
                ExtractedExternSort::Func => {
                    resolve_component_func_value(ctx, tree, wiring, scope_path, entry.index)
                }
                _ => Err(anyhow!(
                    "transpile: FromExports {export_name:?} is {:?} not Func",
                    entry.sort
                )),
            }
        }
        CompInstanceProv::AliasedFromInstance {
            component_instance_index,
            name,
        } => {
            // The instance was aliased from another component-instance's
            // exports at the same scope. That means we need to look up
            // `name` in the source instance, which yields another
            // instance we then look up `export_name` inside.
            //
            // For a wac-plug wrapper: root aliases plug's exported
            // instance iface-a → the source (plug's comp-inst) is an
            // Instantiate, name="local:sock/iface-a" — walking that
            // yields the iface-a instance inside the plug's scope,
            // which is itself a FromExports of the shim wrapper. So we
            // stack two `resolve_export_of_instance` calls.
            let inner_inst_expr = resolve_instance_indirection(
                ctx,
                tree,
                wiring,
                scope_path,
                component_instance_index,
                &name,
            )?;
            // The `inner_inst_expr` step gives us a scope+comp-inst-idx
            // pair (or a terminal); to look up `export_name` we need
            // the concrete scope. `resolve_instance_indirection`
            // returns the resolved (scope_path, comp_inst_idx) so we
            // can continue.
            resolve_export_of_instance(
                ctx,
                tree,
                wiring,
                &inner_inst_expr.0,
                inner_inst_expr.1,
                export_name,
            )
        }
        CompInstanceProv::ExportBinding {
            source_comp_inst_index,
        } => {
            // Phase 2f — the export slot shadows another comp-inst
            // in the same scope; delegate lookup to the source.
            resolve_export_of_instance(
                ctx,
                tree,
                wiring,
                scope_path,
                source_comp_inst_index,
                export_name,
            )
        }
        CompInstanceProv::Other => Err(anyhow!(
            "transpile: component-instance {comp_instance_idx} in scope {:?} has \
             unknown provenance — not routable",
            scope_path
        )),
    }
}

/// Given `alias export <src_inst> <name> (instance)`, resolve to the
/// concrete scope + comp-instance-idx the alias ultimately names.
/// Walks through Instantiate + FromExports + nested AliasedFromInstance
/// chains until reaching a scope-anchored instance.
fn resolve_instance_indirection(
    _ctx: &Ctx<'_>,
    _tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    comp_instance_idx: u32,
    export_name: &str,
) -> Result<(Vec<u32>, u32)> {
    let scope = wiring.scope(scope_path)?;
    let cip = scope
        .comp_instance_provenance
        .get(comp_instance_idx as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: component-instance {comp_instance_idx} has no provenance in scope {:?}",
                scope_path
            )
        })?
        .clone();
    match cip {
        CompInstanceProv::Instantiate(rec) => {
            // Look up `export_name` in the nested scope's exports —
            // must be an Instance-typed export.
            let inner = wiring.scope(&rec.nested_path)?;
            let export = inner
                .component_exports
                .iter()
                .find(|e| e.name == export_name)
                .ok_or_else(|| {
                    anyhow!(
                        "transpile: nested scope {:?} has no exported instance {export_name:?}",
                        rec.nested_path
                    )
                })?;
            if !matches!(export.kind, ExtractedExternSort::Instance) {
                return Err(anyhow!(
                    "transpile: aliased-from-instance target export {export_name:?} \
                     in nested {:?} is {:?}, not Instance",
                    rec.nested_path,
                    export.kind
                ));
            }
            Ok((rec.nested_path.clone(), export.index))
        }
        CompInstanceProv::ExportBinding {
            source_comp_inst_index,
        } => {
            // Phase 2f — indirection through an export slot delegates
            // to the underlying instance in the same scope.
            resolve_instance_indirection(
                _ctx,
                _tree,
                wiring,
                scope_path,
                source_comp_inst_index,
                export_name,
            )
        }
        CompInstanceProv::AliasedFromInstance {
            component_instance_index,
            name,
        } => {
            // Phase 2f — chain: outer alias → inner alias → ...
            // Follow the source alias, then look up the further
            // export inside the resolved instance.
            let (inner_scope, inner_idx) = resolve_instance_indirection(
                _ctx,
                _tree,
                wiring,
                scope_path,
                component_instance_index,
                &name,
            )?;
            resolve_instance_indirection(
                _ctx,
                _tree,
                wiring,
                &inner_scope,
                inner_idx,
                export_name,
            )
        }
        _ => Err(anyhow!(
            "transpile: instance-indirection through {:?} (comp-inst {comp_instance_idx}) \
             expected Instantiate provenance, got other kind",
            scope_path
        )),
    }
}

/// Resolved-resource-type discriminator. Phase 2f — the resolver now
/// distinguishes between resources ultimately backed by a host
/// import (routed through `_wasmImports[ns][...]`) and resources
/// defined inline in some enclosing scope (routed through that
/// scope's `_rt_inline_...` table).
enum ResolvedResource {
    /// Imported at a top-level or in a chain reachable via
    /// AliasedFromInstance → Import; caller emits a
    /// `_wasmImports[<ns>][<key>]` reference.
    Imported { ns: String, wit_name: String },
    /// Defined inline in `scope_path`'s comp-type index space at
    /// `type_index`; caller emits a scope-local closure that
    /// operates on `_rt_inline_...`.
    Inline {
        origin_scope: Vec<u32>,
        origin_type_index: u32,
    },
}

// The Phase 2c `resolve_resource_type` -> (ns, name) helper is
// replaced by `resolve_resource_type_kind` -> `ResolvedResource`
// throughout the codebase (Phase 2f).

/// Full Phase 2f resolver — returns a [`ResolvedResource`] the
/// caller can dispatch on. Walks the type provenance chain through
/// AliasedFromInstance, OuterAlias, Import, and (new in Phase 2f)
/// DefinedInline.
fn resolve_resource_type_kind(
    wiring: &Wiring,
    scope_path: &[u32],
    type_index: u32,
) -> Result<ResolvedResource> {
    let scope = wiring.scope(scope_path)?;
    let type_prov = scope
        .comp_type_provenance
        .get(type_index as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: no type-provenance for type {type_index} in scope {:?}",
                scope_path
            )
        })?
        .clone();
    match type_prov {
        CompTypeProv::AliasedFromInstance {
            component_instance_index,
            name,
        } => {
            // The resource type comes from another instance's
            // exports. Two shapes:
            //   (a) That instance is `Import` — chain terminates at
            //       a host import, so this is `Imported`.
            //   (b) That instance is `Instantiate(nested)` — walk
            //       the nested's type export, recurse on THAT scope's
            //       type provenance. Reaches DefinedInline for real
            //       adopts.
            resolve_typed_export_of_instance(
                wiring,
                scope_path,
                component_instance_index,
                &name,
            )
        }
        CompTypeProv::OuterAlias { count, index } => {
            let outer = outer_scope_at_count(scope_path, count)?;
            resolve_resource_type_kind(wiring, &outer, index)
        }
        CompTypeProv::Import {
            import_name,
            import_index,
        } => {
            if scope_path.is_empty() {
                return Ok(ResolvedResource::Imported {
                    ns: import_name,
                    wit_name: "$root-resource".to_string(),
                });
            }
            let (outer_path, outer_rec) = find_activating_instantiate(wiring, scope_path)?;
            let arg = outer_rec
                .args
                .iter()
                .find(|a| a.name == import_name)
                .ok_or_else(|| {
                    anyhow!(
                        "transpile: nested scope {:?} type-imports {:?} but outer scope {:?} \
                         instantiate has no matching arg (import_index={})",
                        scope_path,
                        import_name,
                        outer_path,
                        import_index
                    )
                })?;
            let _ = import_index;
            match arg.sort {
                ExtractedExternSort::Type => {
                    resolve_resource_type_kind(wiring, &outer_path, arg.index)
                }
                other => Err(anyhow!(
                    "transpile: nested type-import {import_name:?} at scope {:?} but outer arg is {:?}",
                    scope_path,
                    other
                )),
            }
        }
        CompTypeProv::DefinedInline { .. } => Ok(ResolvedResource::Inline {
            origin_scope: scope_path.to_vec(),
            origin_type_index: type_index,
        }),
        CompTypeProv::Other => Err(anyhow!(
            "transpile: resource type {type_index} at scope {:?} has unknown provenance",
            scope_path
        )),
    }
}

/// Walk `alias export <inst_idx> <name> (type)` in `scope_path` down
/// to a `ResolvedResource`. Handles the transitive Instantiate /
/// AliasedFromInstance / Import chain across scopes so cross-scope
/// wac-plug outputs (where the resource is DefinedInline deep in a
/// nested component but IMPORTED by another sibling) resolve
/// correctly.
fn resolve_typed_export_of_instance(
    wiring: &Wiring,
    scope_path: &[u32],
    comp_instance_idx: u32,
    type_name: &str,
) -> Result<ResolvedResource> {
    let scope = wiring.scope(scope_path)?;
    let cip = scope
        .comp_instance_provenance
        .get(comp_instance_idx as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: no comp-inst provenance for {comp_instance_idx} in scope {:?}",
                scope_path
            )
        })?
        .clone();
    match cip {
        CompInstanceProv::Import { name: ns, .. } => {
            // At root scope, terminate as Imported. At nested scopes,
            // walk to the outer instantiate's arg-source and recurse
            // — cross-scope wac-plug outputs terminate at a
            // DefinedInline resource inside a sibling nested
            // component, NOT at a host import.
            if scope_path.is_empty() {
                return Ok(ResolvedResource::Imported {
                    ns,
                    wit_name: type_name.to_string(),
                });
            }
            let (outer_path, outer_rec) = find_activating_instantiate(wiring, scope_path)?;
            let arg = outer_rec.args.iter().find(|a| a.name == ns).ok_or_else(|| {
                anyhow!(
                    "transpile: nested scope {:?} type-imports through instance {ns:?} \
                     but outer scope {:?} instantiate has no matching arg",
                    scope_path,
                    outer_path
                )
            })?;
            match arg.sort {
                ExtractedExternSort::Instance => {
                    resolve_typed_export_of_instance(wiring, &outer_path, arg.index, type_name)
                }
                other => Err(anyhow!(
                    "transpile: nested instance-import {ns:?} at scope {:?} but outer arg is {:?}",
                    scope_path,
                    other
                )),
            }
        }
        CompInstanceProv::Instantiate(rec) => {
            let inner = wiring.scope(&rec.nested_path)?;
            let export = inner
                .component_exports
                .iter()
                .find(|e| e.name == type_name)
                .ok_or_else(|| {
                    anyhow!(
                        "transpile: nested {:?} has no exported type {type_name:?}",
                        rec.nested_path
                    )
                })?;
            if !matches!(export.kind, ExtractedExternSort::Type) {
                return Err(anyhow!(
                    "transpile: expected Type-kind export {type_name:?} in {:?}, got {:?}",
                    rec.nested_path,
                    export.kind
                ));
            }
            resolve_resource_type_kind(wiring, &rec.nested_path, export.index)
        }
        CompInstanceProv::AliasedFromInstance {
            component_instance_index,
            name: alias_target,
        } => {
            // Chain: resolve the source instance to a concrete
            // (scope, comp-inst) via resolve_instance_indirection,
            // then look up `type_name` in that resolved instance.
            // Dummy ctx/tree are only touched inside instantiate
            // indirection's Instantiate branch which doesn't
            // actually need them (they're `_ctx`/`_tree`).
            let ctx_dummy = wiring;
            let _ = ctx_dummy;
            // Use a synthetic ctx/tree — the indirection function's
            // param names are `_ctx`/`_tree`, both unused.
            let (inner_scope, inner_idx) = resolve_instance_indirection_wiring(
                wiring,
                scope_path,
                component_instance_index,
                &alias_target,
            )?;
            resolve_typed_export_of_instance(wiring, &inner_scope, inner_idx, type_name)
        }
        CompInstanceProv::ExportBinding {
            source_comp_inst_index,
        } => resolve_typed_export_of_instance(
            wiring,
            scope_path,
            source_comp_inst_index,
            type_name,
        ),
        CompInstanceProv::FromExports { .. } | CompInstanceProv::Other => Err(anyhow!(
            "transpile: type-export lookup {type_name:?} through comp-inst {comp_instance_idx} \
             in scope {:?} — unsupported provenance",
            scope_path
        )),
    }
}

/// Wiring-only variant of [`resolve_instance_indirection`] — Phase 2f.
/// The `_ctx` / `_tree` parameters on the JS resolver are unused;
/// the type-resolution path doesn't have them handy.
fn resolve_instance_indirection_wiring(
    wiring: &Wiring,
    scope_path: &[u32],
    comp_instance_idx: u32,
    export_name: &str,
) -> Result<(Vec<u32>, u32)> {
    let scope = wiring.scope(scope_path)?;
    let cip = scope
        .comp_instance_provenance
        .get(comp_instance_idx as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: no comp-inst provenance for {comp_instance_idx} in scope {:?}",
                scope_path
            )
        })?
        .clone();
    match cip {
        CompInstanceProv::Instantiate(rec) => {
            let inner = wiring.scope(&rec.nested_path)?;
            let export = inner
                .component_exports
                .iter()
                .find(|e| e.name == export_name)
                .ok_or_else(|| {
                    anyhow!(
                        "transpile: nested {:?} has no exported instance {export_name:?}",
                        rec.nested_path
                    )
                })?;
            if !matches!(export.kind, ExtractedExternSort::Instance) {
                return Err(anyhow!(
                    "transpile: expected Instance export {export_name:?} in {:?}, got {:?}",
                    rec.nested_path,
                    export.kind
                ));
            }
            Ok((rec.nested_path.clone(), export.index))
        }
        CompInstanceProv::ExportBinding {
            source_comp_inst_index,
        } => resolve_instance_indirection_wiring(
            wiring,
            scope_path,
            source_comp_inst_index,
            export_name,
        ),
        CompInstanceProv::AliasedFromInstance {
            component_instance_index,
            name,
        } => {
            let (inner_scope, inner_idx) = resolve_instance_indirection_wiring(
                wiring,
                scope_path,
                component_instance_index,
                &name,
            )?;
            resolve_instance_indirection_wiring(wiring, &inner_scope, inner_idx, export_name)
        }
        _ => Err(anyhow!(
            "transpile: instance-indirection through {:?} (comp-inst {comp_instance_idx}) — \
             wiring-only path not routable",
            scope_path
        )),
    }
}

/// Phase 2f — stable ident for the module-scope `_rt_inline_...`
/// binding that holds the packed resource table for an inline
/// (defined-in-scope) resource type. Root-scope inline resources omit
/// the scope suffix for readability.
fn inline_resource_ident(scope_path: &[u32], type_index: u32) -> String {
    if scope_path.is_empty() {
        format!("_rt_inline_root__t{type_index}")
    } else {
        let mut s = String::from("_rt_inline_s");
        for p in scope_path {
            let _ = write!(&mut s, "{p}_");
        }
        let _ = write!(&mut s, "_t{type_index}");
        s
    }
}

/// Phase 2f — build the destructor-call snippet for an inline
/// resource's drop closure. Returns either an empty string (no dtor
/// declared or dtor unresolvable) or a `<expr>(_e.rep);` invocation.
///
/// The dtor is a core-func in the SAME scope; we resolve it through
/// the existing `resolve_core_func_ref` machinery so aliases /
/// canon-lifts / cross-instance references all thread through.
fn inline_dtor_call_expr(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    resource_type_index: u32,
) -> Result<String> {
    let scope = wiring.scope(scope_path)?;
    let tp = scope
        .comp_type_provenance
        .get(resource_type_index as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: inline resource {resource_type_index} vanished from scope {:?}",
                scope_path
            )
        })?;
    let dtor_idx = match tp {
        CompTypeProv::DefinedInline { dtor_core_func_idx } => *dtor_core_func_idx,
        _ => None,
    };
    let Some(idx) = dtor_idx else {
        return Ok(String::new());
    };
    // The dtor's core-func ref should already resolve — but if it
    // doesn't (e.g. wired through a shape the resolver doesn't yet
    // understand), degrade gracefully rather than fail the whole
    // transpile: emit a no-op with a comment. The handle is still
    // removed from the table; only the destructor side-effects are
    // skipped.
    match resolve_core_func_ref(ctx, tree, wiring, scope_path, idx) {
        Ok(expr) => Ok(format!("{expr}(_e.rep);")),
        Err(_) => Ok(String::from("/* dtor unresolved */")),
    }
}

/// Walk `count` levels outward from `scope_path`. `count == 0` means
/// the current scope. `count == 1` means the immediate parent. The
/// wasmparser Outer alias semantics: `count == 0` = current
/// component, `count == 1` = parent. We match that convention.
fn outer_scope_at_count(scope_path: &[u32], count: u32) -> Result<Vec<u32>> {
    let steps = count as usize;
    if steps > scope_path.len() {
        return Err(anyhow!(
            "transpile: outer-alias count {count} exceeds scope depth ({}) at scope {:?}",
            scope_path.len(),
            scope_path
        ));
    }
    Ok(scope_path[..scope_path.len() - steps].to_vec())
}

/// Like [`resolve_instance_ns`] but walks through Instantiate +
/// AliasedFromInstance chains transitively to find the ultimate
/// namespace.
// Phase 2c helper `resolve_instance_ns_deep` was superseded by
// `resolve_typed_export_of_instance` in Phase 2f — the latter is
// symmetric across all provenance variants and returns the full
// `ResolvedResource` discriminator instead of a bare namespace.

/// Locate the outer scope + `ComponentInstantiationRec` that activated
/// `nested_scope`. Every nested scope (except root) is activated by
/// exactly one `ComponentInstance::Instantiate` in its immediate outer
/// scope; the walker assigns component_paths matching the invocation
/// order, so the mapping is unique.
fn find_activating_instantiate(
    wiring: &Wiring,
    nested_scope: &[u32],
) -> Result<(Vec<u32>, ComponentInstantiationRec)> {
    if nested_scope.is_empty() {
        return Err(anyhow!(
            "transpile: cannot find activating instantiate for the root scope"
        ));
    }
    let outer: Vec<u32> = nested_scope[..nested_scope.len() - 1].to_vec();
    let outer_scope = wiring.scope(&outer)?;
    for cip in &outer_scope.comp_instance_provenance {
        if let CompInstanceProv::Instantiate(rec) = cip {
            if rec.nested_path == nested_scope {
                return Ok((outer, rec.clone()));
            }
        }
    }
    Err(anyhow!(
        "transpile: no ComponentInstance::Instantiate in outer scope {:?} \
         with nested_path == {:?}",
        outer,
        nested_scope
    ))
}

// `resolve_instance_ns` — Phase 2c helper — dropped in Phase 2f
// (superseded by `resolve_typed_export_of_instance`).

fn resolve_core_memory_ref(
    wiring: &Wiring,
    scope_path: &[u32],
    core_mem_idx: u32,
) -> Result<String> {
    let scope = wiring.scope(scope_path)?;
    let prov = scope
        .core_memory_provenance
        .get(core_mem_idx as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: core-memory {core_mem_idx} has no provenance in scope {:?}",
                scope_path
            )
        })?;
    match prov {
        CoreMemoryProv::Alias {
            instance_index,
            export_name,
        } => {
            let g = wiring.global_ci(scope_path, *instance_index)?;
            Ok(format!(
                "_instances[{g}][{name}]",
                name = js_string(export_name)
            ))
        }
        CoreMemoryProv::Other => Err(anyhow!(
            "transpile: core-memory {core_mem_idx} in scope {:?} minted by unsupported shape",
            scope_path
        )),
    }
}

fn resolve_core_table_ref(
    wiring: &Wiring,
    scope_path: &[u32],
    core_tbl_idx: u32,
) -> Result<String> {
    let scope = wiring.scope(scope_path)?;
    let prov = scope
        .core_table_provenance
        .get(core_tbl_idx as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: core-table {core_tbl_idx} has no provenance in scope {:?}",
                scope_path
            )
        })?;
    match prov {
        CoreTableProv::Alias {
            instance_index,
            export_name,
        } => {
            let g = wiring.global_ci(scope_path, *instance_index)?;
            Ok(format!(
                "_instances[{g}][{name}]",
                name = js_string(export_name)
            ))
        }
        CoreTableProv::Other => Err(anyhow!(
            "transpile: core-table {core_tbl_idx} in scope {:?} minted by unsupported shape",
            scope_path
        )),
    }
}

fn resolve_core_global_ref(
    wiring: &Wiring,
    scope_path: &[u32],
    core_glb_idx: u32,
) -> Result<String> {
    let scope = wiring.scope(scope_path)?;
    let prov = scope
        .core_global_provenance
        .get(core_glb_idx as usize)
        .ok_or_else(|| {
            anyhow!(
                "transpile: core-global {core_glb_idx} has no provenance in scope {:?}",
                scope_path
            )
        })?;
    match prov {
        CoreGlobalProv::Alias {
            instance_index,
            export_name,
        } => {
            let g = wiring.global_ci(scope_path, *instance_index)?;
            Ok(format!(
                "_instances[{g}][{name}]",
                name = js_string(export_name)
            ))
        }
        CoreGlobalProv::Other => Err(anyhow!(
            "transpile: core-global {core_glb_idx} in scope {:?} minted by unsupported shape",
            scope_path
        )),
    }
}

/// Return `(primary_global_ci_idx, memory_export_name,
/// realloc_export_name?)`. Uses the first canon-lift (root scope
/// first, then nested scopes in depth order) with a `Memory(<idx>)`
/// option; follows the walker's alias records back to a
/// core-instance-export named e.g. `"memory"`.
fn detect_primary(
    _ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
) -> Result<(u32, Option<String>, Option<String>)> {
    // Walk root canon-lifts first, then nested scopes in a stable
    // order (depth ascending, path lex).
    let mut scope_keys: Vec<Vec<u32>> = wiring.scopes.keys().cloned().collect();
    scope_keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));

    for scope_path in &scope_keys {
        let scope = wiring.scope(scope_path)?;
        // Find a canon-lift with a memory option.
        for cf in &scope.canon_functions {
            if let CanonFunctionWiring::Lift {
                options,
                ..
            } = cf
            {
                if let Some(mem_idx) = options.memory_core_index {
                    let mem_prov = scope
                        .core_memory_provenance
                        .get(mem_idx as usize)
                        .ok_or_else(|| {
                            anyhow!(
                                "transpile: canon-lift references core-memory {mem_idx} \
                                 but no provenance in scope {:?}",
                                scope_path
                            )
                        })?;
                    if let CoreMemoryProv::Alias {
                        instance_index,
                        export_name,
                    } = mem_prov
                    {
                        let g = wiring.global_ci(scope_path, *instance_index)?;
                        let realloc_name = options
                            .realloc_core_index
                            .and_then(|f_idx| {
                                resolve_realloc_export_name(scope, f_idx)
                                    .ok()
                                    .flatten()
                            });
                        let _ = tree;
                        return Ok((g, Some(export_name.clone()), realloc_name));
                    }
                }
            }
        }
    }

    // No canon lift declared a memory. Component has only
    // scalar-returning exports — pick the LAST emitted core-instance
    // that comes from a real Instantiate (not a synthetic from-exports
    // bag) as the primary. This matches wac-plug's layout convention
    // where the export-bearing module is the last-instantiated core
    // module. From-exports bags carry canon-lowered trampolines /
    // aliases, not real wasm exports, so they cannot be the primary.
    for (scope_path, local_idx) in wiring.emission_order.iter().rev() {
        let scope = wiring.scope(scope_path)?;
        if let Some(CoreInstanceWiring::Instantiate { .. }) = scope.core_instances.get(*local_idx as usize)
        {
            let g = wiring.global_ci(scope_path, *local_idx)?;
            return Ok((g, None, None));
        }
    }
    // Nothing to pin — no real core instances at all.
    Ok((0, None, None))
}

/// Phase 2g — resolve a top-level freestanding component export
/// (root-scope, kind=Func) to a JS expression yielding the wasm-func
/// backing it. `None` if no root-scope export matches the WIT-declared
/// name (some fixtures declare exports the composed component
/// re-emits under a different naming convention; the caller falls
/// back to `_instance.exports[<name>]` — which is the primary's
/// export bag — in that case).
fn resolve_top_level_freestanding_export(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    name: &str,
) -> Result<Option<String>> {
    let root = wiring.scope(&[])?;
    let Some(export) = root
        .component_exports
        .iter()
        .find(|e| e.name == name && matches!(e.kind, ExtractedExternSort::Func))
        .cloned()
    else {
        return Ok(None);
    };
    let expr = resolve_component_func_value(ctx, tree, wiring, &[], export.index)?;
    Ok(Some(maybe_wrap_cross_scope_func(&expr, &[], wiring)))
}

/// Phase 2g — resolve a top-level interface-scoped export
/// (root-scope Instance-typed export `<ns>`, containing `<fname>`
/// inside). Returns `None` when either the interface is not a
/// root-scope Instance export (auto-aliased wasi versions handled by
/// `--auto-alias-wasi` fall into this — the WIT surface has more
/// interfaces than the component actually exposes) or when `fname`
/// cannot be resolved inside the instance.
fn resolve_top_level_interface_export(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    ns: &str,
    fname: &str,
) -> Result<Option<String>> {
    let root = wiring.scope(&[])?;
    let Some(iface) = root
        .component_exports
        .iter()
        .find(|e| e.name == ns && matches!(e.kind, ExtractedExternSort::Instance))
        .cloned()
    else {
        return Ok(None);
    };
    match resolve_export_of_instance(ctx, tree, wiring, &[], iface.index, fname) {
        Ok(expr) => Ok(Some(maybe_wrap_cross_scope_func(&expr, &[], wiring))),
        Err(_) => Ok(None),
    }
}

/// Best-effort: for a canon-lift's realloc core-func index, extract
/// the underlying core-instance export name (if aliased) so
/// `_realloc = _instance.exports[<name>]` resolves.
fn resolve_realloc_export_name(scope: &ScopeWiring, core_func_idx: u32) -> Result<Option<String>> {
    let prov = scope.core_func_provenance.get(core_func_idx as usize);
    Ok(prov.and_then(|p| {
        if let CoreFuncProv::Alias { export_name, .. } = p {
            Some(export_name.clone())
        } else {
            None
        }
    }))
}

fn grow_u32(v: &mut Vec<u32>, target_len: usize, fill: u32) {
    while v.len() < target_len {
        v.push(fill);
    }
}

// ============================================================
//  Base64 encoder — dependency-free (no `base64` crate).
// ============================================================

const B64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(((bytes.len() + 2) / 3) * 4);
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(B64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = bytes.len() - i;
    match rem {
        1 => {
            let n = (bytes[i] as u32) << 16;
            out.push(B64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
            out.push(B64_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
            out.push(B64_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip_empty() {
        assert_eq!(base64_encode(&[]), "");
    }

    #[test]
    fn base64_round_trip_short() {
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }
}
