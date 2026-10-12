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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use anyhow::{anyhow, bail, Context, Result};
use wasmparser::{CanonicalFunction, CanonicalOption, Parser, Payload};
use wit_parser::{Resolve, WorldId};

use crate::component::{
    detect_reactor_exports, detect_wasi_reactor_start_shim, walk, ComponentTree,
};
use crate::emit::js::{
    emit_export_body, emit_export_body_wrapped, emit_import_body, emit_import_body_mem,
    emit_imported_resource_binds, emit_scoped_ctor_body, emit_scoped_method_body,
    emit_suspension_backends_export, emit_suspension_guard, emit_type_helpers, js_string,
    suspending_wrap, SuspendSite,
};
use crate::emit::{AsyncFallback, Ctx, EmitOptions};
use crate::marshal::{JS_P3_SCHEDULER, JS_P3_WAITABLES, JS_RUNTIME, JS_SUSPENSION_REGISTRY};
use wit_parser::Function;

/// Emit a self-contained `.mjs` module that instantiates every core
/// module of `component_bytes` and exposes the top-level component
/// exports as JS async functions. See module-level docs.
///
/// Uses `EmitOptions::default()` — for JSPI (`--async-imports`) support
/// or other emission knobs, use [`emit_with_options`].
pub fn emit(resolve: &Resolve, world: WorldId, component_bytes: &[u8]) -> Result<String> {
    emit_with_options(resolve, world, component_bytes, EmitOptions::default())
}

/// Same as [`emit`] plus emission-time knobs — the transpile analog of
/// [`crate::emit::js::emit_with_options`]. Load-bearing knob for
/// Phase 2k is `EmitOptions::async_imports` (JSPI wrapping): each
/// matched import gets a `new WebAssembly.Suspending(async ...)` wrap
/// so a `Promise`-returning JS impl suspends the wasm caller instead
/// of being silently mis-lowered as an object.
///
/// Callers that need the resulting exports to actually suspend must
/// invoke the raw wasm export via `WebAssembly.promising(...)` — see
/// the escape hatch on `_exports._instance.exports[...]` and the
/// `tests/jspi/run.mjs` driver for the canonical shape.
pub fn emit_with_options(
    resolve: &Resolve,
    world: WorldId,
    component_bytes: &[u8],
    options: EmitOptions,
) -> Result<String> {
    #[cfg_attr(not(feature = "asyncify"), allow(unused_mut))]
    let mut tree = walk(component_bytes).map_err(|e| anyhow!("component walker: {e}"))?;
    let mut wiring = extract_wiring(component_bytes)
        .context("failed to extract cross-module wiring from component")?;

    let ctx = Ctx::build_with(resolve, world, options)?;
    reject_unsupported_for_transpile(&ctx)?;

    // Phase 2g: topologically reorder emission_order so cross-scope
    // from-exports references resolve to already-populated
    // `_instances[G]` slots at property-access time. Global indices
    // stay pinned to the shallow-first order plan_emission chose.
    topological_reorder_emission(&ctx, &tree, &mut wiring)
        .context("failed to compute topological emission order")?;

    // Gap C — walk the tree's core modules against the wiring's core
    // instances to find deferred start invocations (reactor
    // `_initialize` / command `_start` exports, or
    // wasm-component-ld start-shim modules whose start-target import
    // needs to fire outside `WebAssembly.instantiate`'s implicit
    // frame). Populates `wiring.deferred_starts`; empty vector for
    // fixtures with no reactor/command entry points, so downstream
    // emit sites can short-circuit cleanly.
    detect_deferred_starts(&tree, &mut wiring)
        .context("failed to detect deferred start invocations")?;

    // Phase 2ℓ.12 (V7) — flag scopes whose core modules use the
    // wit-bindgen 0.36+ *rep-as-handle* convention for their exported
    // resources. Populates `wiring.rep_as_handle_scopes` (silent-safe:
    // empty when no scope exhibits the pattern). Consumed by the
    // sig-typed cross-scope trampoline emitter to swap `_translateHandle`
    // for `_lookupRep` at method boundaries targeting those scopes.
    detect_rep_as_handle_scopes(&tree, &mut wiring)
        .context("failed to detect rep-as-handle exporter scopes")?;

    // PR 2 — populate the reverse (imp_mod, imp_field) → (ns, wit_fn)
    // map so PR 3's async-imports allow-list derivation can query any
    // core-side import for its top-level WIT ancestry as an O(1)
    // lookup. Runs AFTER detect_deferred_starts so any shim-triggered
    // Instantiate → FromExports rewrites are already applied to the
    // wiring state the walker reads.
    populate_core_import_provenance(&tree, &mut wiring)
        .context("failed to populate core-import provenance map")?;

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

    // ----- Asyncify transform pass (PR 3 — allow-list-and-emit) -----
    // Runs strictly after `populate_core_import_provenance` so
    // `asyncify::onlylist_from_wiring` can reverse-look-up every
    // `(imp_mod, imp_field)` to its WIT `(ns, fn_name)`; and strictly
    // before `emit_module_byte_blobs`, which base64-embeds whatever
    // bytes we leave on `tree.core_modules`.
    //
    // Dual mode (PR 4): snapshot the pristine bytes into a sidecar
    // map BEFORE the transform mutates `m.bytes`. The sidecar keys by
    // `(component_path, index_in_component)` — the same tuple
    // `emit_module_byte_blobs` iterates on — so the two-blob emitter
    // can pair each transformed blob with its pristine counterpart.
    // Only allocated when `ships_both_module_variants()`; Asyncify
    // and None allocate zero pristine bytes.
    let mut pristine_by_slot: HashMap<(Vec<u32>, u32), Vec<u8>> = HashMap::new();
    if ctx.options.async_fallback.ships_both_module_variants() {
        pristine_by_slot.reserve(tree.core_modules.len());
        for m in tree.core_modules.iter() {
            pristine_by_slot.insert(
                (m.component_path.clone(), m.index_in_component),
                m.bytes.clone(),
            );
        }
        // Silent-correctness guard: a walker fix that starts producing
        // duplicate (component_path, index_in_component) tuples would
        // silently drop pristine entries and the second-blob emit would
        // fall back to the transformed bytes — indistinguishable from
        // Asyncify-single-blob at runtime.
        debug_assert_eq!(
            pristine_by_slot.len(),
            tree.core_modules.len(),
            "pristine sidecar dropped an entry — non-unique (component_path, index_in_component)?"
        );
    }
    if ctx.options.async_fallback.needs_asyncify_transform() {
        // Wasm64 policy: Asyncify's descriptor layout is wasm32-only
        // (i32 `current_ptr`, i32 `asyncify_start_unwind` param); the
        // BigInt/Number JS-side driver split is not worth two shapes
        // in Phase B. Reject up front rather than emit a driver whose
        // pointer arithmetic silently under/overflows.
        #[cfg(feature = "asyncify")]
        if crate::emit::asyncify::uses_wasm64(&tree) {
            return Err(anyhow!(
                "--async-fallback={} does not support wasm64 modules \
                 (Asyncify descriptor layout is wasm32-only)",
                ctx.options.async_fallback
            ));
        }

        #[cfg(feature = "asyncify")]
        {
            let async_names = onlylist_from_wiring(&tree, &wiring, &ctx.options.async_imports)
                .context("failed to derive Asyncify onlylist from Wiring")?;

            // Skip Binaryen entirely when the derivation produced an
            // empty list — Asyncify with no imports would instrument
            // nothing and still burn ~2× pre/post -O2 wall-clock.
            // Matches the fail-soft discipline of the JSPI wrap sites
            // (a matcher against imports the fixture does not carry
            // is a no-op, not an error).
            if !async_names.is_empty() {
                for m in tree.core_modules.iter_mut() {
                    m.bytes = crate::emit::asyncify::transform_bytes(
                        &m.bytes,
                        &async_names,
                        &ctx.options,
                    )
                    .with_context(|| {
                        format!(
                            "asyncify transform failed for core module at \
                         scope {:?} slot {}",
                            m.component_path, m.index_in_component
                        )
                    })?;
                }
            }
        }

        #[cfg(not(feature = "asyncify"))]
        {
            return Err(anyhow!(
                "--async-fallback={} requires the `asyncify` cargo feature — \
                 rebuild with `cargo install wit-js-bindgen --features asyncify` \
                 (or set WIT_JS_BINDGEN_WASM_OPT=path/to/wasm-opt to shell out \
                 to a system Binaryen install)",
                ctx.options.async_fallback
            ));
        }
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
    if !ctx.options.async_imports.is_empty() {
        writeln!(
            out,
            "// async-imports: supplied (imports wrapped in `_suspend(...)`)"
        )?;
        writeln!(
            out,
            "// async-fallback: {}",
            ctx.options.async_fallback.as_str()
        )?;
    }
    writeln!(out)?;

    out.push_str(JS_RUNTIME);
    writeln!(out)?;

    // Phase C C1 — Option A waitables split. Symmetric to the
    // consumer-role emitter in `emit::js::emit_with_options`. Gate
    // is `ctx.async_surface_seen` (populated in `Ctx::build_with`);
    // the P3 endpoint accessors stay out of the emitted module for
    // any world without a future / stream / async surface. See
    // docs/design-async-phase-c.md §Step 2: C1.
    if ctx.async_surface_seen {
        out.push_str(JS_P3_WAITABLES);
        writeln!(out)?;
        // Phase C C3 — scheduler skeleton (Task / Waitable /
        // WaitableSet / Scheduler classes + wire constants). Symmetric
        // to the consumer-role emitter in
        // `emit::js::emit_with_options`. Emitted AFTER the waitables
        // block so scheduler-side handle-table helpers can reference
        // the endpoint accessors declared above. Unreferenced from
        // wrapper bodies at C3; wired at C5a / C5b.
        out.push_str(JS_P3_SCHEDULER);
        writeln!(out)?;
    }

    // Soft banner + fallback notice. The load-time hard throw that
    // used to live here is gone — the suspension layer in
    // `JS_SUSPENSION_REGISTRY` handles capability detection at call
    // time, so Firefox / Safari hosts can load the module and use its
    // non-suspending call paths freely. Only invocations that would
    // actually suspend throw the lazy per-call error. See
    // `docs/design-async-phase-b.md`.
    if !ctx.options.async_imports.is_empty() {
        out.push_str(JS_SUSPENSION_REGISTRY);
        writeln!(out)?;
        // PR 3 — inline the Asyncify driver right after the suspension
        // registry so it can populate `_SUSPENSION_BACKENDS.asyncify`
        // (which JS_SUSPENSION_REGISTRY declared as `null`). The
        // JSPI-first precedence in `_selectSuspensionBackend` still
        // wins on JSPI-capable hosts.
        if ctx.options.async_fallback.needs_asyncify_transform() {
            out.push_str(crate::marshal::JS_ASYNCIFY_DRIVER);
            writeln!(out)?;
        }
        // PR 4 — Dual mode's pre-compile blob picker. `_selectBlob` is
        // instance-free (uses host globals only) so it is safe to
        // call at module load, unlike `_selectSuspensionBackend`
        // which needs an instance handle for its per-instance
        // availability probe. Emit-order note: keeping the picker
        // adjacent to _SUSPENSION_BACKENDS is a readability win, not
        // a correctness constraint — the two independently probe the
        // same JSPI globals.
        if ctx.options.async_fallback.ships_both_module_variants() {
            out.push_str(crate::marshal::JS_PREFERRED_BLOB_PICKER);
            writeln!(out)?;
        }
        emit_suspension_guard(&mut out)?;
        // PR3.5a Open Q #1 — expose the suspension-backend registry so
        // external callers who own their own instantiation can build a
        // per-instance driver via
        // `SuspensionBackends.asyncify.bindInstance(instance, memName,
        // reallocName)`. Frozen to guard against monkey-patching that
        // would flip a backend's `isAvailable` predicate. Mirrors the
        // Consumer emit at `emit::js::emit_with_options`.
        emit_suspension_backends_export(&mut out)?;
    }

    emit_base64_decoder(&mut out)?;
    let pristine_ref = if ctx.options.async_fallback.ships_both_module_variants() {
        Some(&pristine_by_slot)
    } else {
        None
    };
    emit_module_byte_blobs(&tree, ctx.options.async_fallback, pristine_ref, &mut out)?;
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
    /// Gap C — deferred start-function invocations, in wire order.
    /// Each entry describes a core-instance that either (a) exports a
    /// `_initialize` / `_start` reactor/command entry point OR (b) is
    /// a `wasm-component-ld` start-shim whose start-target import
    /// binding needs to fire post-instantiate. The emitter walks
    /// this list at the end of `instantiate()` (after every core
    /// instance is materialised + every JSPI import trampoline is
    /// wired) and emits an invocation per entry inside a
    /// `WebAssembly.promising` frame under JSPI, or a plain call
    /// otherwise. See [`DeferredStart`] variants for the two shapes.
    deferred_starts: Vec<DeferredStart>,
    /// Phase 2ℓ.12 (V7) — component-scope paths whose core modules use
    /// the wit-bindgen 0.36+ *rep-as-handle* convention for their
    /// exported resources: the module imports `[resource-new]X` and
    /// `[resource-drop]X` from the runtime but does NOT import
    /// `[resource-rep]X` (the compiler dead-code-eliminated the lookup
    /// because the exporter dereferences the incoming handle directly
    /// as the `*mut _XRep<T>` pointer). Cross-scope method trampolines
    /// targeting such a scope must emit `_lookupRep(handle)` (reverse
    /// the JS-side `_rscTableCreateOwn` slot-allocation to get the raw
    /// rep back) instead of `_translateHandle(...)` (which re-mints a
    /// slot handle the rep-as-handle exporter cannot dereference).
    ///
    /// Populated by [`detect_rep_as_handle_scopes`]. Empty when no
    /// scope's core module exhibits the pattern (adopt lane's typical
    /// wit-bindgen 0.36+ shims do; hand-authored fixtures typically
    /// don't).
    rep_as_handle_scopes: HashSet<Vec<u32>>,
    /// PR 2 (Option E Phase B) — reverse map from a core-side wasm
    /// `(component_path, local_core_instance_index, imp_mod,
    /// imp_field)` tuple to the WIT-space `(namespace,
    /// function_name)` pair the import ultimately targets. Populated
    /// by [`populate_core_import_provenance`] AFTER
    /// `plan_emission` + `detect_deferred_starts` mutate the wiring;
    /// consumed by [`Wiring::resolve_core_import_to_wit`] as an
    /// O(1) lookup for the async-imports allow-list derivation (PR 3).
    ///
    /// `namespace` is either `"$root"` for freestanding world imports
    /// or the top-level interface-namespace literal (e.g.
    /// `"local:demo/counter"`, `"wasi:io/streams@0.2.3"`), verbatim
    /// from the WIT world — no version-alias normalisation, the
    /// AsyncImports matcher is the authoritative fuzzy layer.
    /// `function_name` is the WIT-declared name at the terminal
    /// (which may differ from `imp_field` for the hand-authored
    /// `env`-shape family, e.g. wire `env.log` → WIT `log-i32`).
    ///
    /// Not every core import resolves — canon `resource.drop/new/rep`
    /// intrinsics, module-to-module aliases (peer core-instance
    /// exports with no WIT ancestry), and internal composed-component
    /// boundaries that never surface at the top-level WIT world all
    /// omit the entry (query returns `None`). Callers must therefore
    /// treat `None` as "not a WIT import in the top-level world",
    /// never as a lookup error.
    ///
    /// Walk-correctness #3 — the value is a `BTreeSet<...>`; a
    /// non-empty set is the resolved candidate list (size 1 in the
    /// single-activation case, >= 2 when a nested component is
    /// activated more than once with distinct arg bags). Callers
    /// must treat `Some(set)` with `set.len() > 1` as the multi-
    /// activation case and iterate every entry — the async-imports
    /// allow-list derivation opts in the wire when ANY entry
    /// matches. Empty sets are filtered at insertion time (so a
    /// map hit implies at least one candidate).
    core_import_provenance: HashMap<(Vec<u32>, u32, String, String), BTreeSet<(String, String)>>,
    /// Walk-correctness #3 — monotone counter feeding `activation_id`
    /// on every `Instance::Instantiate` and every
    /// `ComponentInstance::Instantiate` observed by [`extract_wiring`].
    /// Bumped once per record; ids are Wiring-global so a mismatch
    /// across scopes never collides.
    next_activation_id: u32,
    /// Walk-correctness #3 — reverse index from a nested-component
    /// scope path to every outer-scope activation that instantiated
    /// it. Populated after [`extract_wiring`] returns (before
    /// [`populate_core_import_provenance`]). A nested scope with an
    /// empty vector is defined but never activated — dead code — and
    /// consumers must treat that as an empty resolution set. Root
    /// (`Vec::new()`) is never present in the map (nothing activates
    /// root).
    activations_of: HashMap<Vec<u32>, Vec<ActivationOf>>,
}

/// Walk-correctness #3 — one entry in [`Wiring::activations_of`]:
/// records the outer scope, the outer scope's local comp-inst slot,
/// the activation_id stamped at parse time, and a clone of the
/// activating `ComponentInstantiationRec` for reverse-walk use.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct ActivationOf {
    /// The outer-scope path that owns the `ComponentInstance::Instantiate`.
    outer_scope: Vec<u32>,
    /// The outer scope's local comp-inst index of the activating
    /// `ComponentInstance::Instantiate` record.
    outer_comp_inst_idx: u32,
    /// The Wiring-global activation id stamped on the underlying rec.
    activation_id: u32,
    /// A clone of the activating `ComponentInstantiationRec` (nested_path,
    /// args, activation_id).
    rec: ComponentInstantiationRec,
}

/// Gap C — one deferred start-function invocation the emitter must
/// fire after every core-instance is materialised.
#[derive(Debug, Clone)]
enum DeferredStart {
    /// The core-instance at `global_ci_idx` exports a function whose
    /// name is `export_name` (`"_initialize"` or `"_start"`) — call
    /// it once. Fires for wit-component-emitted reactor components
    /// (LLVM `--reactor`) whose main module publishes `_initialize`,
    /// and for command-shape modules that expose `_start` outside the
    /// wasi:cli/run trampoline.
    ExportedFunc {
        global_ci_idx: u32,
        export_name: &'static str,
    },
    /// The core-instance at `global_ci_idx` is a `wasm-component-ld`
    /// start-shim (one func import, zero exports, wasm `(start 0)`).
    /// Its instantiation was SKIPPED (the shim's whole purpose was
    /// firing the start section, which under `WebAssembly.instantiate`
    /// happens outside any Promising frame and traps under JSPI).
    /// Instead resolve the shim's arg-name → source-instance /
    /// export-name pair and invoke that function AFTER instantiate
    /// settles.
    ///
    /// `arg_source_global_ci` is the global core-instance index the
    /// shim's `import "" "" (func)` binding was wired to;
    /// `arg_source_export` is the export name inside that instance.
    /// The emitter reaches through
    /// `_instances[arg_source_global_ci][arg_source_export]` for the
    /// callable.
    ShimTarget {
        arg_source_global_ci: u32,
        arg_source_export: String,
    },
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

    /// PR 2 (Option E Phase B) — reverse lookup: given a core-side
    /// wasm import `(imp_mod, imp_field)` at the core-instance
    /// identified by `(comp_path, local_core_inst_idx)`, return the
    /// top-level WIT `(namespace, function_name)` pair the import
    /// ultimately targets. Returns `None` for imports that do not
    /// resolve to a WIT-declared function — canon
    /// `resource.drop/new/rep` intrinsics, peer core-module aliases
    /// (no WIT ancestry), and internal composed-component boundaries
    /// that terminate at a guest-lifted export.
    ///
    /// `namespace` is returned verbatim from the WIT world —
    /// `"$root"` for freestanding imports, or the interface-namespace
    /// literal (e.g. `"local:demo/counter"`,
    /// `"wasi:io/streams@0.2.3"`). No version-alias normalisation —
    /// callers apply that at the AsyncImports matching layer if they
    /// want it.
    ///
    /// The map is populated once by
    /// [`populate_core_import_provenance`] during `emit_with_options`,
    /// so this call is O(1) — the walker is not re-invoked at
    /// lookup time.
    ///
    /// Walk-correctness #3 — returns a `BTreeSet` of candidates
    /// rather than a single pair. `None` means no map entry (canon
    /// intrinsic / peer core-module alias / internal composed
    /// boundary — same semantics as before). `Some(set)` always
    /// carries at least one candidate (empty sets are filtered at
    /// insertion). Callers with `set.len() > 1` must treat every
    /// entry as a possible top-level WIT ancestor and union across
    /// them; the AsyncImports allow-list opts in the wire if ANY
    /// candidate matches.
    pub(crate) fn resolve_core_import_to_wit(
        &self,
        comp_path: &[u32],
        local_core_inst_idx: u32,
        imp_mod: &str,
        imp_field: &str,
    ) -> Option<&BTreeSet<(String, String)>> {
        self.core_import_provenance.get(&(
            comp_path.to_vec(),
            local_core_inst_idx,
            imp_mod.to_string(),
            imp_field.to_string(),
        ))
    }
}

/// Phase 2h — canonical-ABI-relevant WIT type at a boundary. This is
/// the minimum enum an emitter needs to decide how to lift and lower
/// each argument slot across a memory scope. Deeper compound types
/// (record with strings, list of records, variants) collapse to
/// `Aggregate` — the trampoline emitter degrades to Phase 2g's
/// permissive shim with a fail-loud comment in that case.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum WitPrimType {
    /// A single-slot primitive (bool, s/u8..64, f32, f64, char) OR an
    /// enum (which flattens to a single disc slot).
    ///
    /// `slots` is the canonical-ABI flat slot count (always 1 for
    /// scalars). `byte_size` / `byte_align` are the memory-layout
    /// bytes canonical-ABI uses for this type when it appears as a
    /// variant arm, record field, or return-area payload — required
    /// for Phase 2ℓ.6's variant-shaped return marshaling, which must
    /// know the exact byte size of each arm to memcpy without over-
    /// running the caller's return-area allocation.
    ///
    /// Phase C C6e — `float` distinguishes an IEEE 754 float payload
    /// (F32/F64) from an int payload of the same byte width. Required
    /// so `element_descriptor_pair_for_prim` can dispatch to
    /// `_writeF32` / `_readF32` (byte_size=4, float=true) vs
    /// `_writeU32` / `_readU32` (byte_size=4, float=false). Every
    /// existing pattern-match site uses `..` so the field is additive
    /// with zero cascade. See docs/design-async-phase-c6e-walker-endpoint-widening.md
    /// Deviation §1 for why we chose the field over a new ScalarFloat variant.
    Scalar {
        slots: u32,
        byte_size: u32,
        byte_align: u32,
        float: bool,
    },
    /// UTF-8 string — flat (ptr, len) at the boundary.
    String,
    /// list<T> for a POD element type — flat (ptr, len) plus per-
    /// element size for the memcpy.
    ListPod { elem_size: u32, elem_align: u32 },
    /// Resource handle (own/borrow) — single u32 slot. Needs table
    /// translation via `_translateHandle`.
    Handle {
        borrow: bool,
        resource_scope_idx: u32,
    },
    /// Phase 2j — compound record/tuple where every field is a
    /// POD scalar (u8/u16/u32/u64/f32/f64/bool/char/enum). The
    /// canonical-ABI encoding is a contiguous byte layout of `size`
    /// bytes with `align` alignment; both indirect-return and
    /// indirect-arg paths can copy the entire region verbatim
    /// between src and dst memories without per-field lift/lower.
    ///
    /// `flat_slots` is the canonical-ABI flat slot count when the
    /// record is passed FLAT (`flat_slots <= 16`), used to advance
    /// the src cursor when reading flat args. For pure-POD records
    /// this equals the field count.
    RecordPod {
        size: u32,
        align: u32,
        flat_slots: u32,
    },
    /// Phase 2ℓ.5 — `list<tuple<own<resource>|borrow<resource>, string>>`
    /// or its symmetric `list<tuple<string, own<resource>>>`. The
    /// canonical-ABI encoding for the inner tuple is 12 bytes at
    /// align 4 on wasm32:
    ///   * 4 bytes: resource handle (u32)
    ///   * 4 bytes: string ptr (u32)
    ///   * 4 bytes: string len (u32)
    /// The cross-scope trampoline must (a) translate each handle via
    /// `_translateHandle`, and (b) copy each string's bytes into
    /// caller memory via `srcRealloc`. The 16-byte-header memcpy path
    /// (WitPrimType::Aggregate) leaves the base pointer as a dst-mem
    /// address the caller then dereferences into its OWN mem, reading
    /// garbage — the surface manifestation of Gap D on
    /// wasi:filesystem/preopens/get-directories under wac-plug.
    ListOfHandleStringTuple {
        handle_borrow: bool,
        handle_resource_scope_idx: u32,
        handle_first: bool,
    },
    /// Phase 2ℓ.5 — `list<string>`. Canonical-ABI encoding is a
    /// per-element (ptr:u32, len:u32) 8-byte record at align 4. The
    /// trampoline must copy each string's bytes into caller memory
    /// via `srcRealloc`, then rewrite the pair to point at the
    /// caller-memory address. Covers get-arguments' return path
    /// (wasi:cli/environment) and any other list-of-string exports
    /// that cross wac-plug scope boundaries.
    ListOfString,
    /// `list<tuple<string, string>>` (canonical env-var shape) —
    /// per-element 16 bytes at align 4: (k_ptr, k_len, v_ptr, v_len).
    /// Both strings' bytes need copying across memory scopes.
    ListOfStringStringTuple,
    /// Phase 2ℓ.6 — a variant/option/result/enum whose canonical-ABI
    /// byte layout the sig-typed extractor could resolve. Used only
    /// in return position — the trampoline emits an exact-size memcpy
    /// (never the historic 8-byte fallback that clobbered adjacent
    /// bytes when the return-area was smaller). `disc_size` is the
    /// discriminant byte-count (1/2/4 per canonical ABI's num-cases
    /// bucketing); `num_cases` is the max valid discriminant + 1,
    /// used as a fail-loud guard against garbage discriminants that
    /// would otherwise flow through as an unrecognized case.
    ///
    /// Covers: `result<A, B>` (any A/B whose layout resolves),
    /// `option<T>`, `variant { cases }`, standalone `enum` (though
    /// enum still lifts as `Scalar { slots: 1, .. }` for arg
    /// passing — this variant is the RETURN-position wrapper only).
    Variant {
        size: u32,
        align: u32,
        disc_size: u32,
        num_cases: u32,
    },
    /// Phase 2ℓ.7 — a record/tuple with canonical-ABI byte layout
    /// resolved via aligned-sum. Unlike `RecordPod`, fields may include
    /// non-POD scalars (option-of-record, nested variant, embedded
    /// enum/flags) so long as each field's size resolves through the
    /// DefinedMap. The layout is memcpy-safe as long as no field
    /// contains a String or List (those carry pointers into a specific
    /// memory scope that memcpy can't rewrite).
    ///
    /// Used ONLY at RETURN position (indirect_return) and as an ARM
    /// payload inside `Variant` — never at arg position. The trampoline
    /// emits an exact-size `size`-byte memcpy of the return-area
    /// contents into the caller's return-area.
    ///
    /// Covers the `descriptor-stat` shape (record with three
    /// `option<datetime>` fields — 96 bytes on wasm32) that Phase 2ℓ.5's
    /// narrowed 8-byte Aggregate fallback was silently truncating,
    /// corrupting the caller's 104-byte return-area for
    /// `result<descriptor-stat, error-code>` (the p1 adapter's
    /// pre-`fs-open` trap origin per Phase 2ℓ.6 landing doc §4).
    RecordAggregate { size: u32, align: u32 },
    /// Phase 2ℓ.7 — a flags type. Canonical-ABI byte layout mirrors
    /// `js.rs::size_of` for `TypeDefKind::Flags`: 1 byte for ≤8 flags,
    /// 2 for ≤16, `N * 4` for >16 (where `N = ceil(num_flags / 32)`).
    /// Align follows the same bucketing (1 / 2 / 4).
    ///
    /// Used in return position (indirect-return exact-size memcpy) and
    /// as an ARM payload inside `Variant`. Covers the
    /// `descriptor-flags` shape (7 flags → 1 byte) in
    /// `result<descriptor-flags, error-code>`, and the future >8-flag
    /// cases that would need >1-byte payload memcpy.
    Flags { size: u32, align: u32 },
    /// Phase 2ℓ.9 — a standalone enum type carrying its canonical-ABI
    /// byte layout AND its case-count. Formerly enums were coerced to
    /// `Scalar { slots: 1, byte_size, byte_align }`, which is correct
    /// for flat (arg-position) and non-indirect return but drops the
    /// case-count needed for fail-loud discriminant validation.
    ///
    /// Byte size bucketing (per canonical ABI's `disc_bytes`):
    ///   * ≤256 cases   → 1 byte, align 1
    ///   * ≤65,536      → 2 bytes, align 2
    ///   * beyond       → 4 bytes, align 4
    ///
    /// Used ONLY as an ARM payload inside `Variant` (retaining
    /// case-count for downstream defensive checks) — bare enum args
    /// still lower as a single flat i32 slot (canonical flat encoding),
    /// and bare enum returns still lift as the direct scalar (they are
    /// not indirect_return). This variant exists so `field_layout` and
    /// `arm_layout` can report the exact byte layout AND the case-count,
    /// letting later phases add per-arm inner-enum validation on
    /// `result<enum, enum>` returns (the descriptor.get-type shape).
    Enum {
        size: u32,
        align: u32,
        num_cases: u32,
    },
    /// Phase 2ℓ.12 (V8) — `result<list<POD>, E>` return shape. The Ok
    /// arm carries a list<POD> whose backing bytes cross the memory
    /// scope boundary (the shim allocated them in its own realloc,
    /// but the caller reads pointers as offsets into its OWN memory).
    /// The Err arm is memcpy-safe (POD or a variant/enum with byte
    /// layout that resolves through `arm_layout`).
    ///
    /// The trampoline emitter dispatches on the outer discriminant:
    ///   * Ok  (disc=0): copy the list's payload bytes across
    ///     memories using srcRealloc, then write (disc, ptr, len) at
    ///     the caller's return-area.
    ///   * Err (disc=1): memcpy the whole variant `size` bytes — the
    ///     err arm's payload is memcpy-safe.
    ///
    /// Covers wasi:io/streams.input-stream.blocking-read whose return
    /// is `result<list<u8>, StreamError>` — the trap origin V8 in
    /// Phase 2ℓ.11's diagnosis (p1-adapter's
    /// `assert_eq!(data.as_ptr(), ptr)` fired after the pre-fix 8-byte
    /// memcpy left the list header pointing into dstMem).
    ///
    /// Field-name shorthand: `elem_*` = Ok-arm list element layout;
    /// `err_*` = Err-arm total byte layout (variant.arm_layout(err));
    /// `size`/`align` = outer result-variant layout; `disc_size` = 1
    /// (result is always a 2-case variant); `payload_off` = byte
    /// offset from ret_ptr to the payload (list header for Ok, err
    /// bytes for Err) per canonical ABI's
    /// `align_up(disc_size, payload_align)`.
    ResultListErr {
        elem_size: u32,
        elem_align: u32,
        err_size: u32,
        err_align: u32,
        size: u32,
        align: u32,
        disc_size: u32,
        payload_off: u32,
    },
    /// Phase C C6h — error-context handle at a cross-scope boundary.
    /// Structurally a flat 4-byte u32 handle at align 4 (identical
    /// wire shape to Scalar{4,4,false}), but a distinct variant so
    /// the elemDesc factory can dispatch to `_bridgeErrorContext` for
    /// cross-memory transfers (which must bump the refcount on the
    /// unified module-scope `_errCtxTable` before the memcpy so both
    /// peers can independently `error-context.drop`). Same-memory
    /// `copy` is a verbatim 4-byte handle memcpy — no refcount bump
    /// needed for a within-scope rendezvous (writer relinquished
    /// ownership, reader gained it, single handle throughout). See
    /// docs/design-async-phase-c6h-error-context-bridge.md §2 and
    /// docs/design-async-phase-c-dual-table-migration.md §5.
    ErrorContext,
    /// Phase C C6h-follow-2 — list<error-context>. Canonical-ABI wire
    /// shape is a flat (ptr, len) header at 8 bytes / align 4; the
    /// body is `len` per-element u32 handles at 4/4 each. The cross-
    /// scope trampoline emits a copyCross closure invoking
    /// `_copyListOfErrorContext`, which per-element bumps the refcount
    /// on the unified `_errCtxTable` before memcpying the handle so
    /// both peers can independently `error-context.drop` every element.
    /// See docs/design-async-phase-c6h-follow-2-list-error-context.md §5.
    ListOfErrorContext,
    /// Any other compound WIT type. Trampoline emitter degrades.
    Aggregate,
    /// Phase C C6d — future/stream endpoint at a cross-scope boundary.
    /// The bridge trampoline (_bridgeEndpoint) is called for these; the
    /// payload prim resolves via resolve_future_stream_payload_prim.
    /// Currently only populated by fixture 45's cross-scope walker
    /// (added in a follow-up); the WitPrimType arm exists so the
    /// trampoline emitter can react uniformly with the other prim
    /// variants when a future<T>/stream<T> handle crosses a scope
    /// boundary. See docs/design-async-phase-c6d-bridge-endpoint.md
    /// §Step 2 / Deliverable 1.
    Endpoint {
        /// "future.readable" | "future.writable" | "stream.readable" |
        /// "stream.writable" — matches _bridgeEndpoint's `side` arg.
        side: EndpointSide,
        /// Payload prim recovered from the wasmparser future/stream `ty`
        /// index. Aggregate for compound-payload futures (Deviation §6).
        payload_prim: Box<WitPrimType>,
    },
}

/// (size, align) of the OUTER return-area buffer for a cross-scope
/// trampoline's guest-allocates path. Called only for `indirect_return`
/// return types; returns the size + align that `srcRealloc` needs to
/// allocate a src-side ret area big enough for the arm below to write
/// into via `{src_ret_area}`. Values mirror the canonical-ABI wire
/// layout for each `WitPrimType` (list/string headers are 8 bytes at
/// align 4; compound types carry their own resolved layout; the
/// aggregate/scalar fallbacks match the historic 8/4 `_copyBytes` used
/// by their arms).
fn outer_ret_area_layout(prim: &WitPrimType) -> (u32, u32) {
    match prim {
        WitPrimType::RecordPod { size, align, .. } => (*size, *align),
        WitPrimType::RecordAggregate { size, align } => (*size, *align),
        WitPrimType::Variant { size, align, .. } => (*size, *align),
        WitPrimType::Flags { size, align } => (*size, *align),
        WitPrimType::Enum { size, align, .. } => (*size, *align),
        WitPrimType::ResultListErr { size, align, .. } => (*size, *align),
        // (ptr, len) headers — the payload bytes live at pointer-linked
        // addresses that srcRealloc allocates inline inside the arm.
        WitPrimType::String
        | WitPrimType::ListPod { .. }
        | WitPrimType::ListOfString
        | WitPrimType::ListOfStringStringTuple
        | WitPrimType::ListOfHandleStringTuple { .. }
        | WitPrimType::ListOfErrorContext => (8, 4),
        WitPrimType::ErrorContext => (4, 4),
        WitPrimType::Scalar {
            byte_size,
            byte_align,
            ..
        } => (*byte_size, *byte_align),
        WitPrimType::Handle { .. } => (4, 4),
        // Aggregate / Endpoint fall through to the historic 8/4 narrowed
        // fallback the arm bodies already assume. Endpoint's indirect-
        // return path is handled by a separate `endpoint_ret_ptr_name`
        // slot so this branch is inert for it.
        WitPrimType::Aggregate | WitPrimType::Endpoint { .. } => (8, 4),
    }
}

/// Phase C C6d — the four `_bridgeEndpoint` `side` string literals as
/// a typed enum. Keeps the WitPrimType::Endpoint arm from accidentally
/// carrying a typo'd side string that would silently invert the pump
/// direction (see verification concern #2 in
/// docs/design-async-phase-c6d-bridge-endpoint.md §10).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum EndpointSide {
    FutureReadable,
    FutureWritable,
    StreamReadable,
    StreamWritable,
}

#[allow(dead_code)]
impl EndpointSide {
    /// JS string literal the runtime `_bridgeEndpoint` body inspects.
    fn side_literal(&self) -> &'static str {
        match self {
            EndpointSide::FutureReadable => "future.readable",
            EndpointSide::FutureWritable => "future.writable",
            EndpointSide::StreamReadable => "stream.readable",
            EndpointSide::StreamWritable => "stream.writable",
        }
    }
}

/// Phase 2h — WIT function signature at a boundary. Populated during
/// extract_wiring by walking each scope's ComponentTypeSection for
/// Func + Instance types, then indexed by the mangled boundary name
/// (e.g. `"local:sock/iface-a#greet"`).
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct WitSig {
    params: Vec<WitPrimType>,
    result: Option<WitPrimType>,
}

/// Per-scope wiring — one entry per component (root or nested) in the
/// composed component.
#[derive(Debug, Default)]
struct ScopeWiring {
    /// One entry per core-instance in this scope, in wire order.
    core_instances: Vec<CoreInstanceWiring>,
    /// One entry per canonical-function definition, in wire order.
    canon_functions: Vec<CanonFunctionWiring>,
    /// Phase 2h — boundary WIT signatures for internal composed-
    /// component boundaries. Keyed by mangled boundary name (matches
    /// the canonical-ABI export name — e.g. `"local:sock/iface-a#greet"`
    /// for interface funcs, or bare `fname` for freestanding). Populated
    /// by [`extract_boundary_sigs_for_scope`] which walks the scope's
    /// ComponentTypeSection + ComponentImportSection for Instance-typed
    /// imports that declare Func-typed exports.
    boundary_sigs: HashMap<String, WitSig>,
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
    /// Phase C C6e — per-scope side table: comp-type-index → payload
    /// prim for every \`future<T>\` / \`stream<T>\` type declared in this
    /// scope. Populated during \`extract_boundary_sigs_all_scopes\` when
    /// the \`CT::Defined\` arm sees a \`ComponentDefinedType::Future(_)\`
    /// or \`Stream(_)\`. Consumed by \`resolve_future_stream_payload_prim\`
    /// at FutureNew / StreamNew dispatch time. Absent ty-idx entries
    /// yield \`None\` from the resolver; the dispatch site then emits an
    /// emit-time Err (Deliverable 6). Design deviation §3.
    future_stream_payload_prims: HashMap<u32, WitPrimType>,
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
    /// Walk-correctness #3 — Wiring-global monotone id assigned when
    /// this `ComponentInstance::Instantiate` was first observed by
    /// [`extract_wiring`]. Disambiguates two Instantiates that share
    /// the same `nested_path` but supply different arg bags (a nested
    /// component the outer scope activates more than once with
    /// distinct wiring). See `Wiring::activations_of`.
    activation_id: u32,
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
    /// Phase C C6b — canon P3 async intrinsic minted a fresh core func
    /// in this scope. The kind + options carry enough information for
    /// `resolve_core_func_ref` to emit a per-variant scheduler dispatch
    /// (`(_lookupScheduler(_schedulers, _instances[<primary_g>]) ??
    /// _scheduler).<method>(...)`). See
    /// docs/design-async-phase-c6b-intrinsics-wiring.md.
    AsyncIntrinsic {
        kind: AsyncIntrinsicKind,
        options: CanonOptions,
    },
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
    FromExports {
        entries: Vec<CompInstFromExportsEntry>,
    },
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
        /// Walk-correctness #3 — Wiring-global monotone id assigned
        /// when this `Instance::Instantiate` was first observed by
        /// [`extract_wiring`]. Ids are unique across every scope so
        /// two same-module instantiates in different scopes never
        /// collide. Currently emitted but not consumed by the core-
        /// instance walk (per-`local_ci_idx` keying already
        /// disambiguates same-scope multi-inst); reserved for future
        /// per-activation core-instance work.
        #[allow(dead_code)]
        activation_id: u32,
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
    /// Phase C — any of the wide P3 intrinsic set. Inert at C2 — no
    /// downstream consumer yet. See docs/design-async-phase-c2-canon-options.
    AsyncIntrinsic {
        kind: AsyncIntrinsicKind,
        core_func_index: u32,
        options: CanonOptions,
    },
    Other,
}

/// Phase C — flat enum for the P3 canonical async intrinsic set as
/// pinned by wasmparser 0.254. Field names track the wasmparser variants
/// verbatim aside from `memory` -> `memory_core_index` (matches
/// CanonOptions.memory_core_index) and ValType -> u8 (raw wasm valtype
/// byte encoding). Inert at C2 — no downstream consumer.
#[derive(Debug, Clone)]
#[allow(dead_code)]
enum AsyncIntrinsicKind {
    TaskReturn,
    TaskCancel,
    SubtaskDrop,
    SubtaskCancel {
        async_: bool,
    },
    BackpressureInc,
    BackpressureDec,
    ContextGet {
        ty: u8,
        slot: u32,
    },
    ContextSet {
        ty: u8,
        slot: u32,
    },
    ThreadYield {
        cancellable: bool,
    },
    WaitableSetNew,
    WaitableSetDrop,
    WaitableJoin,
    WaitableSetWait {
        cancellable: bool,
        memory_core_index: u32,
    },
    WaitableSetPoll {
        cancellable: bool,
        memory_core_index: u32,
    },
    /// Phase C C6d — carries the wasmparser payload component-type
    /// index recovered at record time so the emit-side dispatcher at
    /// `emit_async_intrinsic_dispatch` (transpile.rs L6229) can build
    /// the elemDesc via `resolve_future_stream_payload_prim`. Prior
    /// C6b unit variant discarded `ty` at map_async_intrinsic time.
    FutureNew {
        ty_idx: u32,
    },
    FutureRead,
    FutureWrite,
    FutureCancelRead {
        async_: bool,
    },
    FutureCancelWrite {
        async_: bool,
    },
    FutureDropReadable,
    FutureDropWritable,
    /// Phase C C6d — see FutureNew.
    StreamNew {
        ty_idx: u32,
    },
    StreamRead,
    StreamWrite,
    StreamCancelRead {
        async_: bool,
    },
    StreamCancelWrite {
        async_: bool,
    },
    StreamDropReadable,
    StreamDropWritable,
    ErrorContextNew,
    ErrorContextDebugMessage,
    ErrorContextDrop,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
struct CanonOptions {
    memory_core_index: Option<u32>,
    realloc_core_index: Option<u32>,
    /// Phase C — canonical async ABI wiring.
    post_return_core_index: Option<u32>,
    is_async: bool,
    callback_core_index: Option<u32>,
    /// Phase C — record string encoding. Today the emitter silently
    /// assumes UTF-8; recording the discipline keeps a future UTF-16
    /// lane possible without another sweep.
    string_encoding: StringEncoding,
    /// Canonical option tag 0x08 — CoreType hint referencing a core-func
    /// type index. Currently captured but not consumed downstream —
    /// reserved for a future emit-side consumer per batch 49 scope memo
    /// (`docs/design-async-phase-c-coretype-gc-canon-option-scope.md`).
    /// Populated by the `CanonicalOption::CoreType(type_idx)` arm inside
    /// `read_canon_options` (see arm below).
    ///
    /// NOTE: dead-code by C6b discipline; `#[allow(dead_code)]` at struct
    /// level already suppresses the unused-field warning. The redundant
    /// field-level attribute is retained per batch 57 user directive as
    /// an explicit local marker of forward-preparation intent.
    #[allow(dead_code)]
    core_type: Option<u32>,
    /// Canonical option tag 0x09 — Gc opt-in for the GC-aware ABI variant
    /// (references, structured types) rather than the linear-memory
    /// variant. Captured here for fail-loud refusal at emit-side entry
    /// points; NOT consumed by any lowering path in this repo.
    ///
    /// The consumer dimension is closed by batch 61 (capture + fail-loud).
    /// The lowering dimension (Phase D — parallel GC-aware ABI lane in
    /// src/marshal.rs) is externally blocked on upstream wasmtime CM+GC
    /// lowering (`todo!("CM+GC")` at 28+ sites in wasmtime-environ/src/
    /// fact/trampoline.rs as of wasmtime 48.0.1). See
    /// docs/design-async-phase-c-gc-canon-option-consumer.md §7.
    ///
    /// NOTE: dead-code by C6b discipline until either (a) upstream lands
    /// CM+GC lowering AND we flip the cm-gc wasmparser feature, or (b) an
    /// external user reports a Gc-bearing component failing at the arm's
    /// fail-loud path.
    #[allow(dead_code)]
    is_gc_lane: bool,
}

/// Canonical string encoding recorded on a lift/lower. Only observed at
/// C2 — no behaviour change for non-UTF-8 values yet (any downstream
/// emitter still assumes UTF-8). See design-async-phase-c2-canon-options.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(dead_code)]
enum StringEncoding {
    #[default]
    Utf8,
    Utf16,
    CompactUtf16,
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
                w.scopes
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
                            // Walk-correctness #3 Step 2 — Wiring-global
                            // monotone id so two same-module instantiates
                            // in different scopes never collide.
                            let activation_id = w.next_activation_id;
                            w.next_activation_id = w.next_activation_id.saturating_add(1);
                            let scope = w.scopes.get_mut(&path).expect("scope inserted above");
                            scope.core_instances.push(CoreInstanceWiring::Instantiate {
                                module_index,
                                args: arg_vec,
                                activation_id,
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
                            let scope = w.scopes.get_mut(&path).expect("scope inserted above");
                            scope
                                .core_instances
                                .push(CoreInstanceWiring::FromExports { entries });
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
                        CanonicalFunction::Lower {
                            func_index,
                            options,
                        } => {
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
                        // Phase C — P3 canonical async intrinsic set.
                        // Each variant mints one new core func into
                        // this scope's core-func space. We record the
                        // freshly-allocated core-func index alongside
                        // the intrinsic kind so downstream consumers
                        // can dispatch — wired at C6b via the
                        // `CoreFuncProv::AsyncIntrinsic` arm of
                        // `resolve_core_func_ref`, which delegates to
                        // `emit_async_intrinsic_dispatch`.
                        entry @ (CanonicalFunction::BackpressureInc
                        | CanonicalFunction::BackpressureDec
                        | CanonicalFunction::TaskReturn { .. }
                        | CanonicalFunction::TaskCancel
                        | CanonicalFunction::ContextGet { .. }
                        | CanonicalFunction::ContextSet { .. }
                        | CanonicalFunction::SubtaskDrop
                        | CanonicalFunction::SubtaskCancel { .. }
                        | CanonicalFunction::ThreadYield { .. }
                        | CanonicalFunction::WaitableSetNew
                        | CanonicalFunction::WaitableSetWait { .. }
                        | CanonicalFunction::WaitableSetPoll { .. }
                        | CanonicalFunction::WaitableSetDrop
                        | CanonicalFunction::WaitableJoin
                        | CanonicalFunction::StreamNew { .. }
                        | CanonicalFunction::StreamRead { .. }
                        | CanonicalFunction::StreamWrite { .. }
                        | CanonicalFunction::StreamCancelRead { .. }
                        | CanonicalFunction::StreamCancelWrite { .. }
                        | CanonicalFunction::StreamDropReadable { .. }
                        | CanonicalFunction::StreamDropWritable { .. }
                        | CanonicalFunction::FutureNew { .. }
                        | CanonicalFunction::FutureRead { .. }
                        | CanonicalFunction::FutureWrite { .. }
                        | CanonicalFunction::FutureCancelRead { .. }
                        | CanonicalFunction::FutureCancelWrite { .. }
                        | CanonicalFunction::FutureDropReadable { .. }
                        | CanonicalFunction::FutureDropWritable { .. }
                        | CanonicalFunction::ErrorContextNew { .. }
                        | CanonicalFunction::ErrorContextDebugMessage { .. }
                        | CanonicalFunction::ErrorContextDrop) => {
                            let core_func_index = scope.core_func_provenance.len() as u32;
                            let (kind, options) = map_async_intrinsic(entry);
                            scope
                                .core_func_provenance
                                .push(CoreFuncProv::AsyncIntrinsic {
                                    kind: kind.clone(),
                                    options: options.clone(),
                                });
                            scope
                                .canon_functions
                                .push(CanonFunctionWiring::AsyncIntrinsic {
                                    kind,
                                    core_func_index,
                                    options,
                                });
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
                let ctr = import_counter_stack
                    .last_mut()
                    .ok_or_else(|| anyhow!("import counter stack empty (path={path:?})"))?;
                for entry in reader {
                    let entry = entry.context("component import section")?;
                    match entry.ty {
                        wasmparser::ComponentTypeRef::Func(_) => {
                            scope
                                .comp_func_provenance
                                .push(CompFuncProv::Import { import_index: *ctr });
                        }
                        wasmparser::ComponentTypeRef::Instance(_) => {
                            scope
                                .comp_instance_provenance
                                .push(CompInstanceProv::Import {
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
                w.scopes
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
                            let nested_path = {
                                let scope = w.scopes.get(&path).expect("scope inserted above");
                                scope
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
                                    })?
                            };
                            let mut arg_vec = Vec::with_capacity(args.len());
                            for a in args.iter() {
                                arg_vec.push(ComponentInstantiateArg {
                                    name: a.name.to_string(),
                                    sort: ExtractedExternSort::from_wp(a.kind),
                                    index: a.index,
                                });
                            }
                            // Walk-correctness #3 Step 2 — Wiring-global
                            // monotone id disambiguates two Instantiates
                            // that share the same nested_path but supply
                            // different arg bags.
                            let activation_id = w.next_activation_id;
                            w.next_activation_id = w.next_activation_id.saturating_add(1);
                            let scope = w.scopes.get_mut(&path).expect("scope inserted above");
                            scope
                                .comp_instance_provenance
                                .push(CompInstanceProv::Instantiate(ComponentInstantiationRec {
                                    nested_path,
                                    args: arg_vec,
                                    activation_id,
                                }));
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
                            let scope = w.scopes.get_mut(&path).expect("scope inserted above");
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
                            scope
                                .comp_instance_provenance
                                .push(CompInstanceProv::ExportBinding {
                                    source_comp_inst_index: entry.index,
                                });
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

    // Phase 2h — second pass over the same bytes to extract boundary
    // WIT signatures for internal composed-component boundaries (e.g.
    // wac-plug's cross-scope alias-of-instance-export chains). Kept as
    // a separate pass so the primary extractor stays focused on wiring
    // provenance; the type-space walker deliberately restricts itself
    // to the shapes trampoline emission actually needs (Func + Instance
    // types with Func-typed exports).
    extract_boundary_sigs_all_scopes(bytes, &mut w)?;

    // Walk-correctness #3 Step 2 — build the reverse
    // `nested_scope -> Vec<ActivationOf>` index. Runs after every
    // scope's `comp_instance_provenance` is populated so an outer
    // scope's Instantiate records are all visible. A nested scope
    // with no entries after this pass is dead code (defined but
    // never instantiated); consumers must treat that as an empty
    // resolution set.
    populate_activations_of(&mut w);

    Ok(w)
}

/// Walk-correctness #3 Step 2 — flatten every scope's
/// `comp_instance_provenance` into `Wiring::activations_of`. The map
/// key is the activated nested-scope path; each value entry names one
/// outer-scope activation. Called once at the end of
/// [`extract_wiring`] — the map is then stable for the remaining
/// lifetime of the `Wiring`.
fn populate_activations_of(w: &mut Wiring) {
    let mut out: HashMap<Vec<u32>, Vec<ActivationOf>> = HashMap::new();
    for (scope_path, scope) in &w.scopes {
        for (local_idx, cip) in scope.comp_instance_provenance.iter().enumerate() {
            if let CompInstanceProv::Instantiate(rec) = cip {
                out.entry(rec.nested_path.clone())
                    .or_insert_with(Vec::new)
                    .push(ActivationOf {
                        outer_scope: scope_path.clone(),
                        outer_comp_inst_idx: local_idx as u32,
                        activation_id: rec.activation_id,
                        rec: rec.clone(),
                    });
            }
        }
    }
    // Sort each vec by activation_id so callers get a deterministic
    // iteration order regardless of HashMap traversal order.
    for v in out.values_mut() {
        v.sort_by_key(|a| a.activation_id);
    }
    w.activations_of = out;
}

/// Second-pass extractor: walks each component scope's type-space and
/// harvests boundary-signature info for cross-scope trampoline
/// emission. Every scope's `boundary_sigs` map is populated with the
/// mangled `<ns>#<name>` keys the from-exports bag entries reference.
///
/// The extractor only recognises three shapes (enough for wac-plug):
///
/// 1. **Instance-typed import** (`import <ns> (instance (type <T>))`)
///    where the instance-type declares `Export(name, Func(<F>))` and
///    `<F>` resolves to a Func with primitive params/result.
/// 2. **Direct Func-typed import** (`import <name> (func (type <F>))`).
/// 3. **Direct Func-typed export** in the ROOT scope's world.
///
/// Deeper compound types collapse to `WitPrimType::Aggregate`; the
/// trampoline emitter degrades to Phase 2g's shim with a fail-loud
/// comment when it can't lift/lower a boundary safely.
fn extract_boundary_sigs_all_scopes(bytes: &[u8], w: &mut Wiring) -> Result<()> {
    use wasmparser::{
        ComponentAlias, ComponentDefinedType, ComponentExternalKind, ComponentOuterAliasKind,
        ComponentType as CT, ComponentTypeRef, ComponentValType, InstanceTypeDeclaration as CITD,
        PrimitiveValType,
    };

    // Per-scope map of type-idx → resolved defined-type. Populated
    // during ComponentTypeSection walk. Used to resolve `ComponentValType::Type`
    // references transitively.
    type DefinedMap = HashMap<u32, WitPrimType>;

    fn prim_to_wit(p: &PrimitiveValType) -> WitPrimType {
        // C6h: `_ => Aggregate` fall-through is now unreachable (every
        // wasmparser 1.254 PrimitiveValType variant has an explicit arm),
        // but keep it as a forward-compat guard for any future wasmparser
        // primitive.
        #[allow(unreachable_patterns)]
        match p {
            PrimitiveValType::Bool | PrimitiveValType::S8 | PrimitiveValType::U8 => {
                WitPrimType::Scalar {
                    slots: 1,
                    byte_size: 1,
                    byte_align: 1,
                    float: false,
                }
            }
            PrimitiveValType::S16 | PrimitiveValType::U16 => WitPrimType::Scalar {
                slots: 1,
                byte_size: 2,
                byte_align: 2,
                float: false,
            },
            PrimitiveValType::S32 | PrimitiveValType::U32 | PrimitiveValType::Char => {
                WitPrimType::Scalar {
                    slots: 1,
                    byte_size: 4,
                    byte_align: 4,
                    float: false,
                }
            }
            PrimitiveValType::F32 => WitPrimType::Scalar {
                slots: 1,
                byte_size: 4,
                byte_align: 4,
                float: true,
            },
            PrimitiveValType::S64 | PrimitiveValType::U64 => WitPrimType::Scalar {
                slots: 1,
                byte_size: 8,
                byte_align: 8,
                float: false,
            },
            PrimitiveValType::F64 => WitPrimType::Scalar {
                slots: 1,
                byte_size: 8,
                byte_align: 8,
                float: true,
            },
            PrimitiveValType::String => WitPrimType::String,
            // Phase C C6h — error-context resolves at the walker's
            // wasmparser-typed entry point so `future<error-context>` /
            // `stream<error-context>` payloads reach the factory's real
            // WitPrimType::ErrorContext arm (and not the no-op stub).
            PrimitiveValType::ErrorContext => WitPrimType::ErrorContext,
            _ => WitPrimType::Aggregate,
        }
    }

    /// Phase 2ℓ.6 — canonical-ABI discriminant byte count for a
    /// variant/option/result/enum with `num_cases` cases. Also
    /// returns the alignment (equal to the byte count).
    fn disc_size_align(num_cases: u32) -> (u32, u32) {
        // Follows wit-js-bindgen's `disc_bytes` in js.rs (which
        // mirrors the canonical-ABI spec's num-cases bucketing).
        let n = num_cases.saturating_sub(1);
        let b = if n <= u8::MAX as u32 {
            1
        } else if n <= u16::MAX as u32 {
            2
        } else {
            4
        };
        (b, b)
    }

    /// Phase 2ℓ.6 — resolve a variant arm's byte (size, align) given
    /// its ComponentValType and the DefinedMap of previously-seen
    /// types. Returns None when the arm type isn't resolvable to a
    /// concrete byte layout (unresolved defined ref, string, list,
    /// nested aggregate) — the caller then falls back to Aggregate
    /// which the trampoline emitter handles with its narrowed
    /// 8-byte fallback.
    fn arm_layout(vt: &ComponentValType, defined: &DefinedMap) -> Option<(u32, u32)> {
        match vt {
            ComponentValType::Primitive(p) => {
                let (sz, al) = prim_size_align(p);
                if sz > 0 {
                    Some((sz, al))
                } else {
                    None
                }
            }
            ComponentValType::Type(idx) => match defined.get(idx) {
                Some(WitPrimType::Scalar {
                    byte_size,
                    byte_align,
                    ..
                }) => Some((*byte_size, *byte_align)),
                Some(WitPrimType::RecordPod { size, align, .. }) => Some((*size, *align)),
                Some(WitPrimType::Variant { size, align, .. }) => Some((*size, *align)),
                // Phase 2ℓ.7 — records with non-POD fields whose canonical
                // byte layout resolves (option/nested-variant/enum/flags
                // inside, but no strings or unresolvable lists).
                Some(WitPrimType::RecordAggregate { size, align }) => Some((*size, *align)),
                // Phase 2ℓ.7 — flags. Bucketed byte size per canonical
                // ABI (1 / 2 / 4 / N*4). Memcpy-safe.
                Some(WitPrimType::Flags { size, align }) => Some((*size, *align)),
                // Phase 2ℓ.9 — standalone enum arm. Byte layout is the
                // discriminant width (1/2/4). num_cases is intentionally
                // discarded here — arm_layout's contract is byte
                // extent, not validation metadata.
                Some(WitPrimType::Enum { size, align, .. }) => Some((*size, *align)),
                Some(WitPrimType::Handle { .. }) => {
                    // Handle is a single u32 slot on wasm32.
                    Some((4, 4))
                }
                _ => None,
            },
        }
    }

    /// Phase 2ℓ.6 — combine (disc_size, arms' size/align max) into a
    /// canonical-ABI variant layout (size, align). Follows the
    /// `variant_size` formula in js.rs verbatim.
    fn variant_layout(disc_size: u32, arms: &[Option<(u32, u32)>]) -> Option<(u32, u32)> {
        let mut payload_align: u32 = 1;
        let mut payload_size: u32 = 0;
        for a in arms {
            match a {
                Some((sz, al)) => {
                    if *al > payload_align {
                        payload_align = *al;
                    }
                    if *sz > payload_size {
                        payload_size = *sz;
                    }
                }
                None => {
                    // A None here means the arm HAS a payload but its
                    // layout wasn't resolvable. Fail loud — callers
                    // fall back to Aggregate.
                    return None;
                }
            }
        }
        let overall_align = disc_size.max(payload_align);
        // align_up
        let payload_off = (disc_size + payload_align - 1) & !(payload_align - 1);
        let unaligned_total = payload_off + payload_size;
        let total = (unaligned_total + overall_align - 1) & !(overall_align - 1);
        Some((total, overall_align))
    }

    /// Canonical-ABI-relevant size + align for a primitive value type.
    /// Only defined for POD types that pack contiguously; strings and
    /// aggregates return (0, 1) as a sentinel.
    fn prim_size_align(p: &PrimitiveValType) -> (u32, u32) {
        match p {
            PrimitiveValType::Bool | PrimitiveValType::S8 | PrimitiveValType::U8 => (1, 1),
            PrimitiveValType::S16 | PrimitiveValType::U16 => (2, 2),
            PrimitiveValType::S32
            | PrimitiveValType::U32
            | PrimitiveValType::F32
            | PrimitiveValType::Char => (4, 4),
            PrimitiveValType::S64 | PrimitiveValType::U64 | PrimitiveValType::F64 => (8, 8),
            _ => (0, 1),
        }
    }

    fn valtype_to_prim(vt: &ComponentValType, defined: &DefinedMap) -> WitPrimType {
        match vt {
            ComponentValType::Primitive(p) => prim_to_wit(p),
            ComponentValType::Type(idx) => {
                defined.get(idx).cloned().unwrap_or(WitPrimType::Aggregate)
            }
        }
    }

    /// True if the given primitive is a pure POD scalar (no strings/
    /// lists inside). Used by the record/tuple compound-with-fields
    /// extractor to detect the "just do a size-bytes memcpy" case.
    fn is_pod_prim(p: &PrimitiveValType) -> bool {
        !matches!(p, PrimitiveValType::String)
    }

    /// Compute (size, align) for a POD primitive; returns None for
    /// non-POD types (string in particular).
    fn pod_prim_layout(p: &PrimitiveValType) -> Option<(u32, u32)> {
        let (sz, al) = prim_size_align(p);
        if sz > 0 && is_pod_prim(p) {
            Some((sz, al))
        } else {
            None
        }
    }

    /// Canonical-ABI aligned record layout: for a sequence of POD
    /// field types (size, align), returns (total_size, max_align,
    /// flat_slot_count). Follows the canonical-ABI aligned-sum rule
    /// documented in the component-model canonical-abi spec: each
    /// field starts at the next `align`-multiple offset, total_size
    /// is padded up to the record's max alignment.
    ///
    /// Returns `None` if any field is non-POD.
    fn record_pod_layout(fields: &[(u32, u32)]) -> (u32, u32, u32) {
        let mut off: u32 = 0;
        let mut max_align: u32 = 1;
        for (sz, al) in fields {
            let a = (*al).max(1);
            if a > max_align {
                max_align = a;
            }
            off = (off + a - 1) & !(a - 1);
            off = off.saturating_add(*sz);
        }
        // Pad to max_align.
        let total = (off + max_align - 1) & !(max_align - 1);
        // Flat slots: one per POD field (canonical-ABI flattens each
        // POD field into a single core-wasm slot regardless of byte
        // size — a u64 field flattens to one i64 slot).
        (total, max_align, fields.len() as u32)
    }

    /// Phase 2ℓ.7 — canonical-ABI byte layout for a flags type with
    /// `num_flags` members. Mirrors `js.rs::size_of` for `Flags` (which
    /// consults `wit_parser::TypeDefKind::Flags::repr()` — the same
    /// bucketing rule):
    ///   * ≤8 flags  → 1 byte, align 1 (u8 backing)
    ///   * ≤16 flags → 2 bytes, align 2 (u16 backing)
    ///   * ≤32 flags → 4 bytes, align 4 (u32 backing)
    ///   * >32       → `ceil(num_flags / 32) * 4` bytes, align 4
    ///                 (canonical repr is a sequence of u32 words)
    fn flags_size_align(num_flags: u32) -> (u32, u32) {
        if num_flags <= 8 {
            (1, 1)
        } else if num_flags <= 16 {
            (2, 2)
        } else if num_flags <= 32 {
            (4, 4)
        } else {
            let words = (num_flags + 31) / 32;
            (words * 4, 4)
        }
    }

    /// Phase 2ℓ.7 — resolve canonical-ABI byte layout (size, align) for
    /// a single field type inside a record/tuple. Broader than
    /// `pod_prim_layout`: accepts any type whose byte layout resolves
    /// through the DefinedMap, INCLUDING non-POD shapes like
    /// option/variant/nested-record/flags/enum. Fails (returns None)
    /// only for fields that carry pointers into a specific memory scope
    /// (String, List) — those would require per-field marshaling
    /// through `_lift_<slug>` / `_lower_<slug>` helpers that the
    /// sig-typed path doesn't emit.
    fn field_layout(vt: &ComponentValType, defined: &DefinedMap) -> Option<(u32, u32)> {
        match vt {
            ComponentValType::Primitive(p) => {
                let (sz, al) = prim_size_align(p);
                if sz > 0 && is_pod_prim(p) {
                    Some((sz, al))
                } else {
                    // String primitive → carries pointers, unresolvable
                    // for memcpy-safe record layout.
                    None
                }
            }
            ComponentValType::Type(idx) => match defined.get(idx) {
                Some(WitPrimType::Scalar {
                    byte_size,
                    byte_align,
                    ..
                }) => Some((*byte_size, *byte_align)),
                Some(WitPrimType::RecordPod { size, align, .. }) => Some((*size, *align)),
                Some(WitPrimType::Variant { size, align, .. }) => Some((*size, *align)),
                Some(WitPrimType::RecordAggregate { size, align }) => Some((*size, *align)),
                Some(WitPrimType::Flags { size, align }) => Some((*size, *align)),
                // Phase 2ℓ.9 — standalone enum field. Memcpy-safe
                // (single-byte or bucketed-2/4-byte discriminant, no
                // pointers). Case-count is discarded — field_layout
                // only reports byte extent.
                Some(WitPrimType::Enum { size, align, .. }) => Some((*size, *align)),
                Some(WitPrimType::Handle { .. }) => Some((4, 4)),
                // ListPod / String / ListOfHandleStringTuple /
                // ListOfString / ListOfStringStringTuple / Aggregate:
                // pointer-carrying or unresolvable — record with such a
                // field can't be memcpy'd across a memory scope boundary.
                _ => None,
            },
        }
    }

    /// Phase 2ℓ.7 — canonical-ABI aligned-sum layout for a record with
    /// arbitrary (possibly non-POD) fields, as long as every field's
    /// byte layout resolves. Returns `None` if any field is
    /// pointer-carrying (string, list) or unresolvable.
    fn try_record_layout(
        field_tys: &[ComponentValType],
        defined: &DefinedMap,
    ) -> Option<(u32, u32)> {
        let mut off: u32 = 0;
        let mut max_align: u32 = 1;
        for vt in field_tys {
            let (sz, al) = field_layout(vt, defined)?;
            let a = al.max(1);
            if a > max_align {
                max_align = a;
            }
            off = (off + a - 1) & !(a - 1);
            off = off.saturating_add(sz);
        }
        // Pad to max_align.
        let total = (off + max_align - 1) & !(max_align - 1);
        Some((total, max_align))
    }

    /// Try to build a `RecordPod` from a sequence of field types (each
    /// a ComponentValType). Requires the `defined` map to have already
    /// resolved any referenced Defined types to prims. Returns None if
    /// any field is non-POD (string / list / nested aggregate).
    fn try_record_pod(field_tys: &[ComponentValType], defined: &DefinedMap) -> Option<WitPrimType> {
        let mut fields: Vec<(u32, u32)> = Vec::with_capacity(field_tys.len());
        for vt in field_tys {
            let (sz, al) = match vt {
                ComponentValType::Primitive(p) => pod_prim_layout(p)?,
                ComponentValType::Type(idx) => {
                    match defined.get(idx) {
                        Some(WitPrimType::Scalar { slots: _, .. }) => {
                            // Scalars come from POD primitives via
                            // prim_to_wit; the extractor here does not
                            // track the underlying size, so fall back
                            // to Aggregate. Callers usually inline the
                            // primitive directly rather than referring
                            // through a type-alias, so this path is
                            // rare enough that dropping to Aggregate
                            // matches the ceiling.
                            return None;
                        }
                        Some(WitPrimType::RecordPod { size, align, .. }) => (*size, *align),
                        _ => return None,
                    }
                }
            };
            fields.push((sz, al));
        }
        let (size, align, flat_slots) = record_pod_layout(&fields);
        Some(WitPrimType::RecordPod {
            size,
            align,
            flat_slots,
        })
    }

    /// Phase 2ℓ.5 — detect the specific `tuple<handle, string>` /
    /// `tuple<string, handle>` shape that `wasi:filesystem/preopens.
    /// get-directories`'s `list<tuple<own<descriptor>, string>>` return
    /// carries. Reported through the `defined` map by pretending it's
    /// a special-shaped RecordPod (size=12, align=4, flat_slots=3)
    /// with a companion `defined_hs_tuple` map (below) telling us
    /// whether the tuple's first field is the handle. `defined_to_prim`
    /// for `list<X>` where `X` matches this pattern then produces
    /// `ListOfHandleStringTuple` instead of Aggregate.
    ///
    /// The two-field decoding lives in an out-parameter here rather
    /// than a new WitPrimType variant for records, to keep the fix
    /// scoped to the get-directories return path without disturbing
    /// Phase 2j's RecordPod extraction contract (which strictly
    /// requires pure POD fields).
    fn detect_handle_string_tuple(
        tys: &[ComponentValType],
        defined: &DefinedMap,
    ) -> Option<(bool, bool, u32)> {
        // Returns (handle_borrow, handle_first, handle_resource_scope_idx)
        // when the tuple is exactly `(Handle, String)` or `(String, Handle)`.
        if tys.len() != 2 {
            return None;
        }
        let resolve = |vt: &ComponentValType| match vt {
            ComponentValType::Primitive(PrimitiveValType::String) => Some(WitPrimType::String),
            ComponentValType::Type(idx) => defined.get(idx).cloned(),
            _ => None,
        };
        let a = resolve(&tys[0])?;
        let b = resolve(&tys[1])?;
        match (&a, &b) {
            (
                WitPrimType::Handle {
                    borrow,
                    resource_scope_idx,
                },
                WitPrimType::String,
            ) => Some((*borrow, true, *resource_scope_idx)),
            (
                WitPrimType::String,
                WitPrimType::Handle {
                    borrow,
                    resource_scope_idx,
                },
            ) => Some((*borrow, false, *resource_scope_idx)),
            _ => None,
        }
    }

    fn defined_to_prim(dt: &ComponentDefinedType<'_>, defined: &DefinedMap) -> WitPrimType {
        match dt {
            ComponentDefinedType::Primitive(p) => prim_to_wit(p),
            ComponentDefinedType::List(inner) => match inner {
                ComponentValType::Primitive(PrimitiveValType::String) => {
                    // Phase 2ℓ.5 — list<string> needs per-element
                    // string-body copy across memory scopes.
                    WitPrimType::ListOfString
                }
                // Phase C C6h-follow-2 — list<error-context> reaches
                // the factory's ListOfErrorContext arm; without this,
                // `prim_size_align(ErrorContext) == (0, 1)` forces the
                // generic Primitive branch below into Aggregate.
                ComponentValType::Primitive(PrimitiveValType::ErrorContext) => {
                    WitPrimType::ListOfErrorContext
                }
                ComponentValType::Primitive(pi) => {
                    let (sz, al) = prim_size_align(pi);
                    if sz > 0 {
                        WitPrimType::ListPod {
                            elem_size: sz,
                            elem_align: al,
                        }
                    } else {
                        WitPrimType::Aggregate
                    }
                }
                ComponentValType::Type(idx) => {
                    // Phase 2j — list<record-of-pod> collapses to a
                    // per-element ListPod with the record's size + align.
                    // list<tuple<...>> follows the same path.
                    if let Some(WitPrimType::RecordPod { size, align, .. }) = defined.get(idx) {
                        return WitPrimType::ListPod {
                            elem_size: *size,
                            elem_align: *align,
                        };
                    }
                    // Phase 2ℓ.5 — list<tuple<handle, string>>. The
                    // marker was stashed in `defined` by the Tuple
                    // arm's detect_handle_string_tuple pass. Promote
                    // it here to a real list variant the trampoline
                    // emitter handles specially.
                    if let Some(WitPrimType::ListOfHandleStringTuple {
                        handle_borrow,
                        handle_resource_scope_idx,
                        handle_first,
                    }) = defined.get(idx)
                    {
                        return WitPrimType::ListOfHandleStringTuple {
                            handle_borrow: *handle_borrow,
                            handle_resource_scope_idx: *handle_resource_scope_idx,
                            handle_first: *handle_first,
                        };
                    }
                    // Phase 2ℓ.5 — list<tuple<string, string>>.
                    if matches!(defined.get(idx), Some(WitPrimType::ListOfStringStringTuple)) {
                        return WitPrimType::ListOfStringStringTuple;
                    }
                    WitPrimType::Aggregate
                }
            },
            ComponentDefinedType::Own(_) => WitPrimType::Handle {
                borrow: false,
                resource_scope_idx: 0,
            },
            ComponentDefinedType::Borrow(_) => WitPrimType::Handle {
                borrow: true,
                resource_scope_idx: 0,
            },
            ComponentDefinedType::Enum(cases) => {
                // Phase 2ℓ.9 — enums flatten to a single disc slot
                // (canonical ABI), but their BYTE layout depends on
                // case-count bucketing (1/2/4). The dedicated `Enum`
                // primitive carries the case-count alongside the byte
                // layout, so later trampoline phases can validate the
                // wire discriminant against `num_cases` (fail-loud
                // silent-corruption discipline). arm_layout/field_layout
                // extract `(size, align)`; the flat-arg lowering path
                // treats it identically to a single-slot Scalar.
                let n = cases.len() as u32;
                let (bs, ba) = disc_size_align(n);
                WitPrimType::Enum {
                    size: bs,
                    align: ba,
                    num_cases: n,
                }
            }
            // Phase 2j — pure-POD record/tuple extraction. Any field
            // that isn't POD (string, list, nested aggregate we can't
            // resolve) falls back to Aggregate.
            //
            // Phase 2ℓ.7 — when POD extraction fails but every field
            // is memcpy-safe (option/nested-record/nested-variant/
            // flags/enum, no strings or lists), fall back to the
            // `RecordAggregate` layout so the return-side trampoline
            // still emits an exact-size memcpy instead of the historic
            // 8-byte Aggregate over-write.
            ComponentDefinedType::Record(fields) => {
                let tys: Vec<ComponentValType> =
                    fields.iter().map(|(_name, vt)| vt.clone()).collect();
                if let Some(pod) = try_record_pod(&tys, defined) {
                    return pod;
                }
                if let Some((size, align)) = try_record_layout(&tys, defined) {
                    return WitPrimType::RecordAggregate { size, align };
                }
                WitPrimType::Aggregate
            }
            ComponentDefinedType::Tuple(tys) => {
                let ts: Vec<ComponentValType> = tys.iter().cloned().collect();
                if let Some(pod) = try_record_pod(&ts, defined) {
                    return pod;
                }
                // Phase 2ℓ.5 — this tuple isn't pure POD. Detect the
                // specific `(handle, string)` / `(string, handle)`
                // shape and mark it with a synthetic
                // `ListOfHandleStringTuple` prim so a wrapping
                // `list<...>` picks it up below. This is a marker use
                // of the variant — `list<X>` where X resolves here
                // produces the list-of-hs-tuple variant; a bare
                // tuple<handle, string> at a boundary (not wrapped in
                // a list) still degrades to Aggregate because the
                // trampoline body currently only handles the list-
                // wrapped form.
                if let Some((borrow, first, scope_idx)) = detect_handle_string_tuple(&ts, defined) {
                    return WitPrimType::ListOfHandleStringTuple {
                        handle_borrow: borrow,
                        handle_resource_scope_idx: scope_idx,
                        handle_first: first,
                    };
                }
                // Phase 2ℓ.5 — tuple<string, string>. Used by
                // wasi:cli/environment.get-environment's return
                // `list<tuple<string, string>>`. Marker: wrapping
                // list<...> picks it up below.
                if ts.len() == 2
                    && matches!(
                        &ts[0],
                        ComponentValType::Primitive(PrimitiveValType::String)
                    )
                    && matches!(
                        &ts[1],
                        ComponentValType::Primitive(PrimitiveValType::String)
                    )
                {
                    return WitPrimType::ListOfStringStringTuple;
                }
                // Phase 2ℓ.7 — non-marker tuple with resolvable
                // (memcpy-safe) field layouts drops to RecordAggregate
                // for exact-size trampoline memcpy.
                if let Some((size, align)) = try_record_layout(&ts, defined) {
                    return WitPrimType::RecordAggregate { size, align };
                }
                WitPrimType::Aggregate
            }
            // Phase 2ℓ.7 — flags. Canonical byte layout is
            // bucketed by number-of-flags (1/2/4/N*4 bytes) exactly like
            // js.rs::size_of's `TypeDefKind::Flags` arm. Populate a
            // dedicated `Flags` prim so arm_layout/field_layout can
            // resolve it inside variant arms and record fields, and so
            // return-position flags get an exact-size memcpy instead of
            // the 8-byte over-write.
            ComponentDefinedType::Flags(names) => {
                let (size, align) = flags_size_align(names.len() as u32);
                WitPrimType::Flags { size, align }
            }
            // Phase 2ℓ.6 — variant-shape returns. The sig-typed
            // extractor previously collapsed all of these to
            // Aggregate, and the trampoline emitter fell through to
            // a fixed 8-byte memcpy that clobbered adjacent bytes
            // when the return-area was smaller (or read garbage past
            // the actual return when it was larger). Compute the
            // canonical-ABI byte layout so the trampoline emits an
            // EXACT-size memcpy and validates the discriminant.
            ComponentDefinedType::Variant(cases) => {
                let n = cases.len() as u32;
                let (disc, _) = disc_size_align(n);
                let arm_layouts: Vec<Option<(u32, u32)>> = cases
                    .iter()
                    .map(|c| c.ty.as_ref().and_then(|vt| arm_layout(vt, defined)))
                    .collect();
                // A `None` in arm_layouts means the arm carries a
                // payload we couldn't resolve. Zero-payload arms
                // (`c.ty.is_none()`) produce Some((0, 1)) via the
                // filter-through, so a bare-case (unit arm) is fine.
                let normalized: Vec<Option<(u32, u32)>> = cases
                    .iter()
                    .zip(arm_layouts.iter())
                    .map(|(c, al)| match c.ty {
                        None => Some((0u32, 1u32)),
                        Some(_) => *al,
                    })
                    .collect();
                match variant_layout(disc, &normalized) {
                    Some((size, align)) => WitPrimType::Variant {
                        size,
                        align,
                        disc_size: disc,
                        num_cases: n,
                    },
                    None => WitPrimType::Aggregate,
                }
            }
            ComponentDefinedType::Option(inner) => {
                // option<T> ~= variant { none, some(T) } — 2 cases,
                // 1-byte disc. arm_layout(inner) resolves T's bytes.
                let inner_layout = arm_layout(inner, defined);
                let arms = vec![Some((0u32, 1u32)), inner_layout];
                match variant_layout(1, &arms) {
                    Some((size, align)) => WitPrimType::Variant {
                        size,
                        align,
                        disc_size: 1,
                        num_cases: 2,
                    },
                    None => WitPrimType::Aggregate,
                }
            }
            ComponentDefinedType::Result { ok, err } => {
                // Phase 2ℓ.12 (V8) — detect `result<list<POD>, E>` up
                // front and emit `ResultListErr` so the trampoline
                // knows to copy the list's backing bytes across
                // memories (the historic `Variant` arm just does an
                // exact-size memcpy of the header — the list pointer
                // remains a dst-memory offset the caller reads as a
                // src-memory offset, silent corruption).
                //
                // Recognition: ok arm is `list<POD>` AND err arm
                // resolves via `arm_layout` (or is empty). Covers
                // `result<list<u8>, StreamError>` — the input-stream.
                // blocking-read return shape.
                let ok_is_list_pod = ok.as_ref().and_then(|vt| match vt {
                    ComponentValType::Type(idx) => match defined.get(idx) {
                        Some(WitPrimType::ListPod {
                            elem_size,
                            elem_align,
                        }) => Some((*elem_size, *elem_align)),
                        _ => None,
                    },
                    _ => None,
                });
                let err_layout_v8 = match err {
                    None => Some((0u32, 1u32)),
                    Some(vt) => arm_layout(vt, defined),
                };
                if let (Some((elem_size, elem_align)), Some((err_size, err_align))) =
                    (ok_is_list_pod, err_layout_v8)
                {
                    // Ok-arm bytes = 8 (list header ptr+len at align 4).
                    // Outer variant layout: disc=1, payload_align = max
                    // of (4 for list, err_align); payload_off =
                    // align_up(disc, payload_align); payload_size = max
                    // of (8, err_size); overall_align = max(disc,
                    // payload_align); total = align_up(payload_off +
                    // payload_size, overall_align).
                    let list_header_align: u32 = 4;
                    let payload_align = list_header_align.max(err_align.max(1));
                    let payload_size = 8u32.max(err_size);
                    let disc_size = 1u32;
                    let payload_off = (disc_size + payload_align - 1) & !(payload_align - 1);
                    let overall_align = disc_size.max(payload_align);
                    let unaligned = payload_off + payload_size;
                    let total = (unaligned + overall_align - 1) & !(overall_align - 1);
                    return WitPrimType::ResultListErr {
                        elem_size,
                        elem_align,
                        err_size,
                        err_align,
                        size: total,
                        align: overall_align,
                        disc_size,
                        payload_off,
                    };
                }
                // result<A, B> ~= variant { ok(A?), err(B?) } —
                // 2 cases, 1-byte disc.
                let ok_layout = match ok {
                    None => Some((0u32, 1u32)),
                    Some(vt) => arm_layout(vt, defined),
                };
                let err_layout = match err {
                    None => Some((0u32, 1u32)),
                    Some(vt) => arm_layout(vt, defined),
                };
                let arms = vec![ok_layout, err_layout];
                match variant_layout(1, &arms) {
                    Some((size, align)) => WitPrimType::Variant {
                        size,
                        align,
                        disc_size: 1,
                        num_cases: 2,
                    },
                    None => WitPrimType::Aggregate,
                }
            }
            // Phase C C6e — lift Future/Stream to a `WitPrimType::Endpoint`
            // carrying the payload prim (recovered via `valtype_to_prim`
            // over the current scope's DefinedMap) and the readable side
            // (Deviation §2 — component-model type declarations only
            // expose the readable perspective; the writable peer is
            // minted at runtime by `futureNew`/`streamNew`). The
            // trampoline emitter's Endpoint arm at
            // `emit_cross_scope_trampoline_body` then routes through the
            // `_bridgeEndpoint(...)` runtime helper. Compound payloads
            // (record/variant/list) surface as `Aggregate` inside the
            // Endpoint, which the elemDesc factory degrades to a no-op
            // stub per Deviation §5.
            //
            // Aggregate-position future/stream is still gated ahead of
            // this by `crate::emit::validate_no_future_stream_in_aggregates`,
            // so a Future/Stream ever reaching an aggregate field is a
            // walker bug — no need to guard here.
            ComponentDefinedType::Future(inner) => {
                let payload = match inner {
                    Some(vt) => valtype_to_prim(vt, defined),
                    None => WitPrimType::Aggregate,
                };
                WitPrimType::Endpoint {
                    side: EndpointSide::FutureReadable,
                    payload_prim: Box::new(payload),
                }
            }
            ComponentDefinedType::Stream(inner) => {
                let payload = match inner {
                    Some(vt) => valtype_to_prim(vt, defined),
                    None => WitPrimType::Aggregate,
                };
                WitPrimType::Endpoint {
                    side: EndpointSide::StreamReadable,
                    payload_prim: Box::new(payload),
                }
            }
            _ => WitPrimType::Aggregate,
        }
    }

    /// Phase 2ℓ.7 — walk an instance type's declarations, returning
    /// `(type_exports_by_name, func_exports_by_name)`. Isolated as a
    /// helper because the ComponentImportSection path (boundary-sig
    /// extraction) and the ComponentAliasSection path
    /// (InstanceExport{kind=Type} alias resolution — Phase 2ℓ.7's
    /// cross-scope datetime fix) both need this walk.
    ///
    /// `outer_scopes` is a slice of outer-scope DefinedMaps in
    /// outward-to-inward order — the LAST entry is the DIRECT enclosing
    /// scope. Used to resolve `ComponentAlias::Outer{kind=Type, count,
    /// index}` inside CITD::Alias arms (count=1 → look at
    /// outer_scopes.last()). Without this, `alias outer 1 N (type M)`
    /// inside a wasi:filesystem/types instance-type declaration leaves
    /// inner_defined[M] empty; subsequent option<M> / record fields
    /// fail to resolve → the outer result<descriptor-stat, error-code>
    /// degrades to Aggregate → trampoline's 8-byte over-write hits.
    fn walk_instance_decls<'d>(
        decls: &[CITD<'d>],
        outer_scopes: &[&DefinedMap],
        outer_funcs: &[&HashMap<u32, WitSig>],
    ) -> (HashMap<String, WitPrimType>, HashMap<String, WitSig>) {
        let mut inner_defined: DefinedMap = HashMap::new();
        let mut inner_funcs: HashMap<u32, WitSig> = HashMap::new();
        let mut type_exports: HashMap<String, WitPrimType> = HashMap::new();
        let mut func_exports: HashMap<String, WitSig> = HashMap::new();
        let mut inner_ti: u32 = 0;
        for d in decls {
            match d {
                CITD::Type(ct) => {
                    match ct {
                        CT::Defined(dt) => {
                            let snapshot = inner_defined.clone();
                            inner_defined.insert(inner_ti, defined_to_prim(dt, &snapshot));
                        }
                        CT::Func(ft) => {
                            let params: Vec<WitPrimType> = ft
                                .params
                                .iter()
                                .map(|(_, vt)| valtype_to_prim(vt, &inner_defined))
                                .collect();
                            let result = ft
                                .result
                                .as_ref()
                                .map(|vt| valtype_to_prim(vt, &inner_defined));
                            inner_funcs.insert(inner_ti, WitSig { params, result });
                        }
                        _ => {}
                    }
                    inner_ti += 1;
                }
                CITD::Alias(alias) => {
                    // Phase 2ℓ.7 — resolve Outer{kind=Type} aliases from
                    // the enclosing scopes' defined_stack. `count=1`
                    // targets the direct enclosing scope
                    // (outer_scopes.last()); larger counts walk further
                    // out.
                    if let ComponentAlias::Outer {
                        kind: ComponentOuterAliasKind::Type,
                        count,
                        index,
                    } = alias
                    {
                        // count is 1-indexed for the immediate outer.
                        let cnt = *count as usize;
                        let n = outer_scopes.len();
                        if cnt >= 1 && cnt <= n {
                            let target = &outer_scopes[n - cnt];
                            if let Some(p) = target.get(index).cloned() {
                                inner_defined.insert(inner_ti, p);
                            }
                        }
                        // C6m §Q7 — an outer Type alias may target a
                        // func-type defined at the outer scope
                        // (`(type $produce_ty (func async (result ...)))`).
                        // Without also carrying the WitSig into
                        // `inner_funcs`, a subsequent Export{Func(fidx)}
                        // decl that points at this alias's inner index
                        // finds nothing → `boundary_sigs` for the
                        // instance-wrapped import stays empty → cross-
                        // scope trampoline falls through to Phase 2g's
                        // identity shim. Mirror the outer func_stack
                        // lookup here.
                        let fn_cnt = *count as usize;
                        let fn_n = outer_funcs.len();
                        if fn_cnt >= 1 && fn_cnt <= fn_n {
                            let target = &outer_funcs[fn_n - fn_cnt];
                            if let Some(sig) = target.get(index).cloned() {
                                inner_funcs.insert(inner_ti, sig);
                            }
                        }
                    }
                    inner_ti += 1;
                }
                CITD::Export { name, ty } => {
                    match ty {
                        ComponentTypeRef::Func(fidx) => {
                            if let Some(sig) = inner_funcs.get(fidx).cloned() {
                                func_exports.insert(name.name.to_string(), sig);
                            }
                            // Func exports don't allocate a new type-
                            // space slot (Phase 2j empirical verification).
                        }
                        ComponentTypeRef::Type(bounds) => {
                            if let wasmparser::TypeBounds::Eq(src_idx) = bounds {
                                if let Some(p) = inner_defined.get(src_idx).cloned() {
                                    inner_defined.insert(inner_ti, p.clone());
                                    type_exports.insert(name.name.to_string(), p);
                                }
                                if let Some(fsig) = inner_funcs.get(src_idx).cloned() {
                                    inner_funcs.insert(inner_ti, fsig);
                                }
                            }
                            inner_ti += 1;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        (type_exports, func_exports)
    }

    // Walk the component structure and populate per-scope type slots
    // + boundary sigs. Runs a fresh wasmparser pass (~50-100 μs on
    // typical composed components).
    let mut path: Vec<u32> = Vec::new();
    let mut next_child_at_depth: Vec<u32> = vec![0];
    let mut core_module_depth: u32 = 0;

    // Per-scope stacks — one entry per active nesting depth.
    let mut func_stack: Vec<HashMap<u32, WitSig>> = vec![HashMap::new()];
    let mut instance_stack: Vec<HashMap<u32, Vec<CITD<'_>>>> = vec![HashMap::new()];
    let mut defined_stack: Vec<DefinedMap> = vec![HashMap::new()];
    // Component-type index counter per scope.
    let mut type_index_stack: Vec<u32> = vec![0];
    // Phase 2ℓ.7 — component-instance-index cursor per scope. Distinct
    // from `type_index_stack`: component-space instances have their
    // own index space, populated by ComponentImportSection (Instance-
    // typed imports) and ComponentInstanceSection (Instantiate /
    // FromExports).
    let mut ci_cursor_stack: Vec<u32> = vec![0];
    // Phase 2ℓ.7 — per-scope map: component-instance-index →
    // (imported-instance's exported type-name → resolved WitPrimType).
    // Populated when a ComponentImportSection sees an
    // Instance-typed import. Consumed by ComponentAliasSection's
    // InstanceExport{kind=Type} arm to resolve `alias export <instance>
    // "<name>" (type <new>)` without re-walking the instance's decls.
    let mut imported_inst_exports_stack: Vec<HashMap<u32, HashMap<String, WitPrimType>>> =
        vec![HashMap::new()];

    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.context("wasmparser payload (P2h type pass)")?;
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
                path.push(ord);
                grow_u32(&mut next_child_at_depth, path.len() + 1, 0);
                func_stack.push(HashMap::new());
                instance_stack.push(HashMap::new());
                defined_stack.push(HashMap::new());
                type_index_stack.push(0);
                ci_cursor_stack.push(0);
                imported_inst_exports_stack.push(HashMap::new());
            }
            Payload::End(_) => {
                if !path.is_empty() {
                    path.pop();
                    while next_child_at_depth.len() > path.len() + 1 {
                        next_child_at_depth.pop();
                    }
                    func_stack.pop();
                    instance_stack.pop();
                    defined_stack.pop();
                    type_index_stack.pop();
                    ci_cursor_stack.pop();
                    imported_inst_exports_stack.pop();
                }
            }
            Payload::ModuleSection { .. } => {
                core_module_depth = 1;
            }
            Payload::ComponentTypeSection(reader) => {
                for entry in reader {
                    let entry = entry.context("component type section (P2h)")?;
                    let ti_snapshot = *type_index_stack.last().unwrap();
                    match entry {
                        CT::Defined(dt) => {
                            let defined_snapshot = defined_stack.last().unwrap().clone();
                            let p = defined_to_prim(&dt, &defined_snapshot);
                            // Phase C C6f — the side table lookup contract is
                            // "return the ELEMDESC PRIM for a future/stream
                            // ty-idx" (consumed by
                            // `element_descriptor_pair_for_prim` at
                            // FutureNew/StreamNew dispatch, which has no
                            // Endpoint arm and would fall through to the
                            // no-op stub). `defined_to_prim` wraps
                            // Future/Stream in `WitPrimType::Endpoint {
                            // payload_prim, .. }`; unwrap the payload here
                            // so the side table stores the raw payload prim
                            // (Scalar / RecordPod / etc.) that the factory
                            // knows how to dispatch on. Non-endpoint types
                            // pass through verbatim.
                            let payload_for_table = match &p {
                                WitPrimType::Endpoint { payload_prim, .. } => {
                                    Some((**payload_prim).clone())
                                }
                                _ => None,
                            };
                            defined_stack.last_mut().unwrap().insert(ti_snapshot, p);
                            // Phase C C6e — record future<T> / stream<T> payload
                            // prim under the type-space index so
                            // `resolve_future_stream_payload_prim` can return
                            // `Some(prim)` at FutureNew / StreamNew dispatch
                            // time. Absent ty-idx (None payload or non-
                            // future/stream) leaves the resolver's map empty
                            // for that index — resolver returns None and the
                            // dispatch site fails at emit time per Deliverable 6.
                            if let Some(payload_prim) = payload_for_table {
                                if let Some(scope) = w.scopes.get_mut(&path) {
                                    scope
                                        .future_stream_payload_prims
                                        .insert(ti_snapshot, payload_prim);
                                }
                            }
                        }
                        CT::Func(ft) => {
                            let defined = defined_stack.last().unwrap().clone();
                            let params: Vec<WitPrimType> = ft
                                .params
                                .iter()
                                .map(|(_, vt)| valtype_to_prim(vt, &defined))
                                .collect();
                            let result = ft.result.as_ref().map(|vt| valtype_to_prim(vt, &defined));
                            func_stack
                                .last_mut()
                                .unwrap()
                                .insert(ti_snapshot, WitSig { params, result });
                        }
                        CT::Instance(decls) => {
                            instance_stack
                                .last_mut()
                                .unwrap()
                                .insert(ti_snapshot, decls.to_vec());
                        }
                        _ => {}
                    }
                    *type_index_stack.last_mut().unwrap() += 1;
                }
            }
            // Component-level aliases whose kind is Type allocate a new
            // slot in the component type-space. Non-Type kinds allocate
            // their own kind-spaces (func / instance / component /
            // module / value) which don't shift the type-index cursor.
            //
            // Historically this pass only tracked ComponentTypeSection
            // entries, which drifted the cursor whenever alias-derived
            // types (e.g. `alias export N "descriptor" (type (;M;))`)
            // interleaved with definitions. Any subsequent Instance-
            // typed import that referenced a high-indexed type — like
            // `wasi:filesystem/preopens@0.2.3 (instance (type 27))` —
            // then missed `instance_stack` lookup, and its boundary sig
            // was never populated. The consequence was that the cross-
            // scope trampoline emitter for `get-directories` fell
            // through to the Phase 2g passthrough shim, silently
            // corrupting the caller-supplied return-area (Gap D).
            Payload::ComponentAliasSection(reader) => {
                for entry in reader {
                    let entry = entry.context("component alias section (P2h)")?;
                    // Phase 2ℓ.7 — resolve InstanceExport{kind=Type}
                    // and Outer{kind=Type} aliases into `defined_stack`
                    // so subsequent record/variant field references
                    // find the layout. Without this the wac-plug'd
                    // wasi:filesystem/types nested component's
                    // `alias export $wasi:clocks/wall-clock@0.2.3
                    //  "datetime" (type $datetime (;11;))` leaves slot
                    // 11 empty → `option<$datetime>` (type 18) doesn't
                    // resolve → `descriptor-stat` (type 19) degrades
                    // to Aggregate → the outer `result<descriptor-stat,
                    // error-code>` (type 55) also degrades → the
                    // trampoline hits the 8-byte fallback that clobbers
                    // 40 bytes of the caller's 48-byte return-area
                    // (Phase 2ℓ.6 landing doc §4's load-bearing trap).
                    match entry {
                        ComponentAlias::InstanceExport {
                            kind,
                            instance_index,
                            name,
                        } if matches!(kind, ComponentExternalKind::Type) => {
                            let cur = *type_index_stack.last().unwrap();
                            if let Some(exports) = imported_inst_exports_stack
                                .last()
                                .unwrap()
                                .get(&instance_index)
                            {
                                if let Some(p) = exports.get(name).cloned() {
                                    defined_stack.last_mut().unwrap().insert(cur, p);
                                }
                            }
                            *type_index_stack.last_mut().unwrap() += 1;
                        }
                        ComponentAlias::Outer { kind, count, index }
                            if matches!(kind, ComponentOuterAliasKind::Type) =>
                        {
                            let cur = *type_index_stack.last().unwrap();
                            // `count` = number of scopes to walk up
                            // from the current one. `defined_stack.len()
                            //  - 1 - count as usize` is the target
                            // stack index.
                            let depth = defined_stack.len();
                            let target = (depth as u32).checked_sub(1 + count);
                            if let Some(target_depth) = target {
                                if let Some(p) = defined_stack
                                    .get(target_depth as usize)
                                    .and_then(|m| m.get(&index).cloned())
                                {
                                    defined_stack.last_mut().unwrap().insert(cur, p);
                                }
                            }
                            *type_index_stack.last_mut().unwrap() += 1;
                        }
                        _ => {}
                    }
                }
            }
            Payload::ComponentImportSection(reader) => {
                // Imports whose type is `Type` allocate a type slot too
                // (rare in wac-plug output — the shim tends to Instance-
                // import — but the component-model type-index space is
                // shared across imports/exports/aliases/type-sections).
                //
                // Phase 2ℓ.7 — a `(import "..." (type <new> (eq <src>)))`
                // aliases the source type into the new type slot. Copy
                // the resolved `defined_stack` entry across so
                // subsequent record fields / variant arms that reference
                // the new slot (typically via `$name` aliases in the
                // component's own body) resolve to the same
                // canonical-ABI layout. Without this the wasi:filesystem/
                // types nested component's `(import "import-type-datetime"
                // (type 5 (eq 4)))` leaves slot 5 empty in defined_stack;
                // the subsequent `type 18 = option<$datetime>` then finds
                // no layout for slot 5 → `arm_layout` returns None →
                // `descriptor-stat` degrades to Aggregate → the outer
                // `result<descriptor-stat, error-code>` also degrades →
                // the trampoline hits the 8-byte fallback that clobbers
                // 40 bytes of the caller's 48-byte return-area (the
                // load-bearing pre-`fs-open` trap origin).
                for entry in reader.clone().into_iter() {
                    let entry = entry.context("component import section type-slot (P2h)")?;
                    if let ComponentTypeRef::Type(bounds) = entry.ty {
                        let cur = *type_index_stack.last().unwrap();
                        if let wasmparser::TypeBounds::Eq(src_idx) = bounds {
                            if let Some(p) = defined_stack.last().unwrap().get(&src_idx).cloned() {
                                defined_stack.last_mut().unwrap().insert(cur, p);
                            }
                        }
                        *type_index_stack.last_mut().unwrap() += 1;
                    }
                }
                // Phase 2ℓ.7 — advance the component-instance-index
                // cursor for every Instance-typed import (component-
                // space instances have their own index space, distinct
                // from the type-index space). Populate the per-scope
                // `imported_inst_exports_stack` so
                // ComponentAliasSection can resolve
                // InstanceExport{kind=Type} aliases by looking up the
                // named export in the imported instance's decls.
                let import_ns_prefix_map: Vec<(String, u32, u32)> = {
                    let mut out = Vec::new();
                    for entry in reader.clone().into_iter() {
                        let Ok(entry) = entry else { continue };
                        if let ComponentTypeRef::Instance(idx) = entry.ty {
                            let ci = *ci_cursor_stack.last().unwrap();
                            out.push((entry.name.name.to_string(), idx, ci));
                            *ci_cursor_stack.last_mut().unwrap() += 1;
                        }
                    }
                    out
                };
                let funcs = func_stack.last().unwrap().clone();
                let insts = instance_stack.last().unwrap().clone();
                let scope_path = path.clone();
                if let Some(scope) = w.scopes.get_mut(&scope_path) {
                    for (ns, inst_ty_idx, ci_idx) in &import_ns_prefix_map {
                        if let Some(decls) = insts.get(inst_ty_idx) {
                            // Pass all outer scopes' defined_stack in
                            // outward-to-inward order. Instance-type
                            // decls with `alias outer 1 N` reference
                            // the direct enclosing scope's type space.
                            let outer_scopes: Vec<&DefinedMap> = defined_stack.iter().collect();
                            let outer_funcs_ref: Vec<&HashMap<u32, WitSig>> =
                                func_stack.iter().collect();
                            let (type_exports, func_exports) =
                                walk_instance_decls(decls, &outer_scopes, &outer_funcs_ref);
                            // Register Func exports as boundary sigs
                            // under `<ns>#<fname>` — matches the
                            // canonical-ABI export name mangling used
                            // by the emitter's from-exports bags.
                            //
                            // C6m §Q7 keying contract — the consumer-
                            // side lookup at `emit_cross_scope_func_ref`
                            // reaches this key via `boundary_sig_lookup_keys`
                            // which returns `[bare, "{ns}#{fname}", ...]`;
                            // any drift in this key shape MUST be
                            // mirrored in that helper or instance-
                            // wrapped boundaries silently degrade to
                            // Phase 2g's identity shim.
                            for (fname, sig) in &func_exports {
                                let key = format!("{ns}#{fname}");
                                scope.boundary_sigs.insert(key, sig.clone());
                            }
                            // Cache the instance's Type exports for
                            // later alias resolution.
                            imported_inst_exports_stack
                                .last_mut()
                                .unwrap()
                                .insert(*ci_idx, type_exports);
                        }
                    }
                    // Also handle direct Func imports. Keyed under
                    // bare `entry.name.name` (no `ns#` prefix — there
                    // is no enclosing instance-import namespace).
                    // C6m §Q7 keying contract — `boundary_sig_lookup_keys`
                    // yields the bare key FIRST so this direct-func
                    // path preserves fixture 4A's byte-identical hit
                    // on iteration 1.
                    for entry in reader.into_iter().flatten() {
                        if let ComponentTypeRef::Func(fidx) = entry.ty {
                            if let Some(sig) = funcs.get(&fidx).cloned() {
                                let key = entry.name.name.to_string();
                                scope.boundary_sigs.insert(key, sig);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Convert a wasmparser `ValType` to its raw wasm binary encoding byte.
/// Phase C — used to store `ContextGet`/`ContextSet` slot types on
/// `AsyncIntrinsicKind` without pulling wasmparser into every consumer.
/// Non-numeric types collapse to 0; today the validator only accepts
/// `I32`/`I64` for context slots.
fn valtype_to_u8(v: wasmparser::ValType) -> u8 {
    match v {
        wasmparser::ValType::I32 => 0x7f,
        wasmparser::ValType::I64 => 0x7e,
        wasmparser::ValType::F32 => 0x7d,
        wasmparser::ValType::F64 => 0x7c,
        wasmparser::ValType::V128 => 0x7b,
        wasmparser::ValType::Ref(_) => 0,
    }
}

/// Phase C — map a wasmparser `CanonicalFunction` async-intrinsic
/// variant to the emitter-local `AsyncIntrinsicKind` + `CanonOptions`.
/// Only the P3 intrinsic set is handled here; the caller filters other
/// variants (Lift/Lower/Resource*/thread.*/…). Consumed by C6b's
/// `CoreFuncProv::AsyncIntrinsic` recording site (`resolve_core_func_ref`),
/// which delegates to `emit_async_intrinsic_dispatch` at emit time.
fn map_async_intrinsic(entry: CanonicalFunction) -> (AsyncIntrinsicKind, CanonOptions) {
    use AsyncIntrinsicKind as K;
    match entry {
        CanonicalFunction::BackpressureInc => (K::BackpressureInc, CanonOptions::default()),
        CanonicalFunction::BackpressureDec => (K::BackpressureDec, CanonOptions::default()),
        CanonicalFunction::TaskReturn { options, .. } => {
            (K::TaskReturn, read_canon_options(&options))
        }
        CanonicalFunction::TaskCancel => (K::TaskCancel, CanonOptions::default()),
        CanonicalFunction::ContextGet { ty, slot } => (
            K::ContextGet {
                ty: valtype_to_u8(ty),
                slot,
            },
            CanonOptions::default(),
        ),
        CanonicalFunction::ContextSet { ty, slot } => (
            K::ContextSet {
                ty: valtype_to_u8(ty),
                slot,
            },
            CanonOptions::default(),
        ),
        CanonicalFunction::SubtaskDrop => (K::SubtaskDrop, CanonOptions::default()),
        CanonicalFunction::SubtaskCancel { async_ } => {
            (K::SubtaskCancel { async_ }, CanonOptions::default())
        }
        CanonicalFunction::ThreadYield { cancellable } => {
            (K::ThreadYield { cancellable }, CanonOptions::default())
        }
        CanonicalFunction::WaitableSetNew => (K::WaitableSetNew, CanonOptions::default()),
        CanonicalFunction::WaitableSetWait {
            cancellable,
            memory,
        } => (
            K::WaitableSetWait {
                cancellable,
                memory_core_index: memory,
            },
            CanonOptions::default(),
        ),
        CanonicalFunction::WaitableSetPoll {
            cancellable,
            memory,
        } => (
            K::WaitableSetPoll {
                cancellable,
                memory_core_index: memory,
            },
            CanonOptions::default(),
        ),
        CanonicalFunction::WaitableSetDrop => (K::WaitableSetDrop, CanonOptions::default()),
        CanonicalFunction::WaitableJoin => (K::WaitableJoin, CanonOptions::default()),
        CanonicalFunction::StreamNew { ty } => {
            (K::StreamNew { ty_idx: ty }, CanonOptions::default())
        }
        CanonicalFunction::StreamRead { options, .. } => {
            (K::StreamRead, read_canon_options(&options))
        }
        CanonicalFunction::StreamWrite { options, .. } => {
            (K::StreamWrite, read_canon_options(&options))
        }
        CanonicalFunction::StreamCancelRead { async_, .. } => {
            (K::StreamCancelRead { async_ }, CanonOptions::default())
        }
        CanonicalFunction::StreamCancelWrite { async_, .. } => {
            (K::StreamCancelWrite { async_ }, CanonOptions::default())
        }
        CanonicalFunction::StreamDropReadable { .. } => {
            (K::StreamDropReadable, CanonOptions::default())
        }
        CanonicalFunction::StreamDropWritable { .. } => {
            (K::StreamDropWritable, CanonOptions::default())
        }
        CanonicalFunction::FutureNew { ty } => {
            (K::FutureNew { ty_idx: ty }, CanonOptions::default())
        }
        CanonicalFunction::FutureRead { options, .. } => {
            (K::FutureRead, read_canon_options(&options))
        }
        CanonicalFunction::FutureWrite { options, .. } => {
            (K::FutureWrite, read_canon_options(&options))
        }
        CanonicalFunction::FutureCancelRead { async_, .. } => {
            (K::FutureCancelRead { async_ }, CanonOptions::default())
        }
        CanonicalFunction::FutureCancelWrite { async_, .. } => {
            (K::FutureCancelWrite { async_ }, CanonOptions::default())
        }
        CanonicalFunction::FutureDropReadable { .. } => {
            (K::FutureDropReadable, CanonOptions::default())
        }
        CanonicalFunction::FutureDropWritable { .. } => {
            (K::FutureDropWritable, CanonOptions::default())
        }
        CanonicalFunction::ErrorContextNew { options } => {
            (K::ErrorContextNew, read_canon_options(&options))
        }
        CanonicalFunction::ErrorContextDebugMessage { options } => {
            (K::ErrorContextDebugMessage, read_canon_options(&options))
        }
        CanonicalFunction::ErrorContextDrop => (K::ErrorContextDrop, CanonOptions::default()),
        // Callers pre-filter to only pass the P3 intrinsic subset —
        // anything else (Lift/Lower/Resource*/thread.*/spawn/etc.) is
        // handled by dedicated arms above the delegating call site.
        // Reaching here means the caller filter drifted from this
        // helper: fail loud so C3+ maintenance keeps them in lockstep.
        other => {
            unreachable!("map_async_intrinsic reached with non-async-intrinsic variant: {other:?}")
        }
    }
}

fn read_canon_options(opts: &[CanonicalOption]) -> CanonOptions {
    let mut co = CanonOptions::default();
    for o in opts {
        match o {
            CanonicalOption::Memory(i) => co.memory_core_index = Some(*i),
            CanonicalOption::Realloc(i) => co.realloc_core_index = Some(*i),
            CanonicalOption::PostReturn(i) => co.post_return_core_index = Some(*i),
            CanonicalOption::Async => co.is_async = true,
            CanonicalOption::Callback(i) => co.callback_core_index = Some(*i),
            CanonicalOption::UTF8 => co.string_encoding = StringEncoding::Utf8,
            CanonicalOption::UTF16 => co.string_encoding = StringEncoding::Utf16,
            CanonicalOption::CompactUTF16 => co.string_encoding = StringEncoding::CompactUtf16,
            // wasmparser 0.254 also carries `CoreType(_)` and `Gc`;
            // `CoreType(_)` is CAPTURED into `CanonOptions.core_type` by
            // batch 57 (dead-code, forward preparation — no downstream
            // reader today). `Gc` is CAPTURED into `CanonOptions.is_gc_lane`
            // by batch 61 (Phase A); every emit-side consumer of the
            // resulting `CanonOptions` fails LOUD when `is_gc_lane` is set
            // (Phase B — see the `options.is_gc_lane` bail!() / panic!()
            // sites in `detect_primary`, `detect_scope_primaries`,
            // `resolve_scope_primary_global_ci`, and
            // `resolve_core_func_ref`'s AsyncIntrinsic arm). Phase D — the
            // parallel GC-aware ABI lane — remains externally blocked on
            // upstream wasmtime CM+GC lowering. See
            // docs/design-async-phase-c-gc-canon-option-consumer.md §7.
            CanonicalOption::CoreType(type_idx) => {
                co.core_type = Some(*type_idx);
            }
            CanonicalOption::Gc => {
                co.is_gc_lane = true;
                // Fail-loud refusal happens at emit-side entry points that
                // would need to consume this flag — see the bail!() /
                // panic!() sites listed above.
            }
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
            .with_context(|| {
                format!(
                    "computing predecessors for scope {:?} local core-instance {}",
                    scope_path, local_idx
                )
            })?;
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
            if p == g_self {
                continue;
            }
            if !seen.insert(*p) {
                continue;
            }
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

/// Gap C — detect deferred start invocations on every instantiated
/// core module.
///
/// Walks `wiring`'s emission order and, for each `Instantiate` entry,
/// looks up the target core module in `tree.core_modules` (matched by
/// (component_path, index_in_component)). Applies two detection
/// heuristics per module:
///
/// 1. **wasm-component-ld reactor start-shim.**
///    [`detect_wasi_reactor_start_shim`] returns `Some(_)` when the
///    module has exactly the shim shape (one func import, zero
///    exports, wasm `(start 0)`). The shim exists purely so the
///    engine's `(start)` invocation fires the imported function under
///    the runtime's Promising frame. Under `WebAssembly.instantiate`
///    the start section runs eagerly WITHOUT a Promising frame — any
///    JSPI-suspending import the target transitively reaches traps
///    with "trying to suspend without a promising frame". The
///    emitter's remedy: skip the shim's `WebAssembly.instantiate`
///    call and fire the resolved import target after every other
///    core-instance settles.
/// 2. **Reactor `_initialize` / command `_start` exports.**
///    [`detect_reactor_exports`] returns which of those two names the
///    module exports. Either signals that the module needs a post-
///    instantiate init call before user exports become safe to
///    invoke.
///
/// Both cases append a [`DeferredStart`] to `wiring.deferred_starts`.
/// The emitter walks that list at the end of `instantiate()` (after
/// every JSPI import wrapper is wired) and fires each invocation
/// inside a `WebAssembly.promising` frame under JSPI so
/// Suspending imports the initializer transitively reaches have a
/// boundary to yield to.
///
/// For the shim case, this function also mutates the shim's core-
/// instance entry to a synthetic `FromExports { entries: [] }` so
/// downstream emission still allocates the `_instances[G]` slot but
/// skips the `WebAssembly.instantiate` call. The shim's start-target
/// import [0]'s field-name is re-parsed from the module's raw bytes
/// to compose the deferred-invoke reference.
fn detect_deferred_starts(tree: &ComponentTree, wiring: &mut Wiring) -> Result<()> {
    // Build a lookup: (component_path, index_in_component) -> &CoreModule
    // so per-instance module-bytes access is O(1) at the cost of a
    // single pre-pass over `tree.core_modules`.
    let mut module_by_slot: HashMap<(Vec<u32>, u32), &crate::component::CoreModule> =
        HashMap::with_capacity(tree.core_modules.len());
    for m in &tree.core_modules {
        module_by_slot.insert((m.component_path.clone(), m.index_in_component), m);
    }

    // Collect deferred starts + shim conversions in one pass over the
    // emission order. Mutating `wiring.scopes` requires a two-phase
    // approach: gather the (scope_path, local_idx, DeferredStart,
    // maybe convert-to-from-exports) list first, then apply it.
    let mut collected: Vec<(Vec<u32>, u32, DeferredStart, bool)> = Vec::new();

    for (scope_path, local_idx) in &wiring.emission_order {
        let scope = wiring.scope(scope_path)?;
        let ci = scope
            .core_instances
            .get(*local_idx as usize)
            .ok_or_else(|| {
                anyhow!(
                    "deferred-start scan: scope {:?} local {} out of range",
                    scope_path,
                    local_idx
                )
            })?;
        let CoreInstanceWiring::Instantiate {
            module_index, args, ..
        } = ci
        else {
            // FromExports bags don't have instantiate-triggered starts.
            continue;
        };
        let module = match module_by_slot.get(&(scope_path.clone(), *module_index)) {
            Some(m) => *m,
            None => {
                // Shouldn't happen; the walker + wiring extractor
                // agree on the module space. Skip defensively rather
                // than fail — a missing module here would already have
                // tripped downstream instantiation.
                continue;
            }
        };
        let global = wiring.global_ci(scope_path, *local_idx)?;

        // Case 1: shim shape → skip instantiate, invoke arg's target.
        if let Some(_shim_start_idx) = detect_wasi_reactor_start_shim(&module.bytes) {
            // Parse the shim's import field-name (import [0] under the
            // module_name we get from args[0].name — for the canonical
            // wasm-component-ld shim both are "" but we don't hard-
            // code that in case a future toolchain rev picks other
            // names).
            let field_name = shim_import_field_name(&module.bytes).ok_or_else(|| {
                anyhow!(
                    "deferred-start scan: shim at scope {:?} local {} matched shape but its \
                     import section did not yield a field name (walker/parser disagreement)",
                    scope_path,
                    local_idx
                )
            })?;
            // Resolve the arg[0] source instance → its global index.
            // The shim has exactly one func import; args wire it via
            // (module_name -> source_core_instance). We look up the
            // first (and only) arg's source.
            let arg = args.first().ok_or_else(|| {
                anyhow!(
                    "deferred-start scan: shim at scope {:?} local {} has no instantiate \
                     args to resolve the start-target from",
                    scope_path,
                    local_idx
                )
            })?;
            let source_global = wiring.global_ci(scope_path, arg.core_instance_index)?;
            collected.push((
                scope_path.clone(),
                *local_idx,
                DeferredStart::ShimTarget {
                    arg_source_global_ci: source_global,
                    arg_source_export: field_name,
                },
                true,
            ));
            continue;
        }

        // Case 2: module exports _initialize or _start.
        let reactor = detect_reactor_exports(&module.bytes);
        // Preference: prefer `_initialize` (reactor-style; safe to
        // call unconditionally, no side-effect on stdout/argv) over
        // `_start` (command-style; typically only fires once via
        // wasi:cli/run's canon-lifted trampoline anyway). A module
        // that exports both is exceptionally rare in the wild but the
        // preference lets a reactor+command hybrid still work.
        if reactor.has_initialize {
            collected.push((
                scope_path.clone(),
                *local_idx,
                DeferredStart::ExportedFunc {
                    global_ci_idx: global,
                    export_name: "_initialize",
                },
                false,
            ));
        } else if reactor.has_start {
            collected.push((
                scope_path.clone(),
                *local_idx,
                DeferredStart::ExportedFunc {
                    global_ci_idx: global,
                    export_name: "_start",
                },
                false,
            ));
        }
    }

    // Apply the collected results: append each DeferredStart in the
    // emission order encountered, and rewrite each shim's core-
    // instance entry to an empty FromExports bag so downstream
    // emission allocates the slot without firing the start section.
    for (scope_path, local_idx, start, convert_shim) in collected {
        wiring.deferred_starts.push(start);
        if convert_shim {
            let scope = wiring.scopes.get_mut(&scope_path).ok_or_else(|| {
                anyhow!(
                    "deferred-start apply: scope {:?} disappeared between collect and apply",
                    scope_path
                )
            })?;
            let slot = scope
                .core_instances
                .get_mut(local_idx as usize)
                .ok_or_else(|| {
                    anyhow!(
                        "deferred-start apply: scope {:?} local {} out of range",
                        scope_path,
                        local_idx
                    )
                })?;
            *slot = CoreInstanceWiring::FromExports {
                entries: Vec::new(),
            };
        }
    }

    Ok(())
}

fn detect_rep_as_handle_scopes(tree: &ComponentTree, wiring: &mut Wiring) -> Result<()> {
    use wasmparser::{Parser, Payload, TypeRef};
    // Per-scope: resources seen with new / drop / rep intrinsics.
    // Populated across every core module in the scope. Cross-module
    // union is correct: wit-component may split the resource intrinsic
    // imports across a main module + a shim module in the same
    // component scope; we only conclude "no [resource-rep]" if no
    // module in the scope imports it.
    let mut per_scope: HashMap<Vec<u32>, (HashSet<String>, HashSet<String>, HashSet<String>)> =
        HashMap::new();

    for m in &tree.core_modules {
        for payload in Parser::new(0).parse_all(&m.bytes) {
            let payload = match payload {
                Ok(p) => p,
                Err(_) => break,
            };
            let Payload::ImportSection(reader) = payload else {
                continue;
            };
            for imp in reader.into_imports() {
                let imp = match imp {
                    Ok(i) => i,
                    Err(_) => continue,
                };
                // Only care about function imports of the shape
                // `[export]<iface>` / `[resource-*]<name>`.
                if !matches!(imp.ty, TypeRef::Func(_)) {
                    continue;
                }
                if !imp.module.starts_with("[export]") {
                    continue;
                }
                let (new_set, drop_set, rep_set) = per_scope
                    .entry(m.component_path.clone())
                    .or_insert_with(|| (HashSet::new(), HashSet::new(), HashSet::new()));
                if let Some(rest) = imp.name.strip_prefix("[resource-new]") {
                    new_set.insert(rest.to_string());
                } else if let Some(rest) = imp.name.strip_prefix("[resource-drop]") {
                    drop_set.insert(rest.to_string());
                } else if let Some(rest) = imp.name.strip_prefix("[resource-rep]") {
                    rep_set.insert(rest.to_string());
                }
            }
        }
    }

    for (scope_path, (new_set, drop_set, rep_set)) in per_scope {
        // A resource is rep-as-handle iff `[resource-new]X` and
        // `[resource-drop]X` are both imported but `[resource-rep]X` is
        // NOT. We flag the scope if ANY resource matches.
        let any_rep_as_handle = new_set
            .iter()
            .any(|name| drop_set.contains(name) && !rep_set.contains(name));
        if any_rep_as_handle {
            wiring.rep_as_handle_scopes.insert(scope_path);
        }
    }

    Ok(())
}

// ============================================================
//  PR 2 (Option E Phase B) — reverse core-import → WIT lookup.
//
//  Populates `Wiring::core_import_provenance` with an O(1) reverse
//  map keyed by `(component_path, local_core_instance_index, imp_mod,
//  imp_field)` and valued at `(wit_namespace, wit_function_name)`.
//  Consumed by PR 3's async-imports allow-list derivation
//  (`onlylist_from_wiring`) but exposed here as a standalone reverse
//  walker so its correctness can be tested in isolation.
//
//  Design notes (see `docs/design-async-phase-b.md` §Allow-list
//  derivation, and the PR 2 research briefs):
//
//   * The walker is `imp_mod`-string-agnostic. Any of jco's `"$root"`
//     / `"<pkg>:<name>/<iface>[@ver]"` conventions, hand-authored
//     WATs' `"env"` convention, or wac-plug's interface-literal
//     convention all pass through the same structural chain:
//     enclosing scope's `Instantiate.args["<imp_mod>"]` → source
//     core-instance's `FromExports.entries["<imp_field>"]` →
//     `core_func_provenance` Lower → `comp_func_provenance` →
//     `tree.imports` for the terminal WIT name. Only used as a
//     fast-path filter is the `imp_mod` string; the authoritative
//     answer always comes from the chain walk.
//
//   * Returns `None` (no map entry) for:
//       - Canon `resource.drop/new/rep` intrinsics (not WIT-declared
//         functions; asyncifying them is a category error).
//       - Peer core-module aliases (source `Instantiate` not
//         `FromExports` — bytes are a raw core export, no WIT
//         ancestry).
//       - Internal composed-component boundaries whose walk
//         terminates at a `CompFuncProv::Lift` (guest-lifted, no
//         top-level WIT import surface). Confirmed correct for
//         `91-wac-plug.wasm` (zero top-level WIT imports).
//
//   * Version-alias fuzziness (e.g. wire `wasi:io/streams@0.2.0` vs
//     WIT-declared `@0.2.3`) is NOT normalised here — we return the
//     WIT-declared namespace verbatim. `AsyncImports::matches` at
//     the PR 3 layer is the authoritative fuzzy matcher; keeping
//     normalisation there preserves the user's spec grammar.
//
//   * Disambiguation: keying on `(component_path,
//     local_core_inst_idx, imp_mod, imp_field)` means the same
//     `(imp_mod, imp_field)` pair at two different core instances
//     (or two different scopes) resolves independently — each
//     Instantiate uniquely names one owning source-instance.
// ============================================================

fn populate_core_import_provenance(tree: &ComponentTree, wiring: &mut Wiring) -> Result<()> {
    // O(1) lookup from (scope_path, core-module-slot) to module
    // bytes — mirrors `detect_deferred_starts`'s pre-pass.
    let mut module_by_slot: HashMap<(Vec<u32>, u32), &crate::component::CoreModule> =
        HashMap::with_capacity(tree.core_modules.len());
    for m in &tree.core_modules {
        module_by_slot.insert((m.component_path.clone(), m.index_in_component), m);
    }

    let mut out: HashMap<(Vec<u32>, u32, String, String), BTreeSet<(String, String)>> =
        HashMap::new();
    // Clone the emission order so the loop body can hold `&wiring`
    // for provenance lookups; the field itself is not mutated
    // inside the loop (only assigned to at the end).
    let order = wiring.emission_order.clone();
    for (scope_path, local_idx) in &order {
        let Some(scope) = wiring.scopes.get(scope_path) else {
            continue;
        };
        let Some(ci) = scope.core_instances.get(*local_idx as usize) else {
            continue;
        };
        let CoreInstanceWiring::Instantiate { module_index, .. } = ci else {
            // FromExports bags don't have wasm-side imports of their
            // own — nothing to reverse-resolve.
            continue;
        };
        let Some(module) = module_by_slot.get(&(scope_path.clone(), *module_index)) else {
            // Wiring / walker disagreement — skip defensively. A real
            // mismatch would already have tripped downstream
            // instantiation with a clearer error.
            continue;
        };
        for (imp_mod, imp_field) in parse_core_module_imports(&module.bytes) {
            // Walk-correctness #3 Step 5 — insert the full set of
            // candidate WIT surfaces (may be size >= 2 when a
            // nested component is activated more than once with
            // distinct arg bags). Empty sets — walked but no WIT
            // ancestry — are dropped so `resolve_core_import_to_wit`
            // returning `Some(_)` always implies at least one
            // candidate.
            let hits = resolve_core_import_walk(
                tree, wiring, scope_path, *local_idx, &imp_mod, &imp_field,
            );
            if !hits.is_empty() {
                out.insert((scope_path.clone(), *local_idx, imp_mod, imp_field), hits);
            }
        }
    }
    wiring.core_import_provenance = out;
    Ok(())
}

// ============================================================
//  PR 4 Phase A (batch 65) — inverse map: WIT-import → consuming
//  core-instances.
//
//  Consumes `Wiring::core_import_provenance` (already populated by
//  `populate_core_import_provenance`) and returns the reverse fan-out:
//
//    (wit_ns, wit_fn_name)  →  { (scope_path, local_core_inst_idx), … }
//
//  Foundation for PR 4 (per-instance driver map). Downstream batches:
//
//   * Batch 66 (Phase B) — `SuspendSite::LocalDriverAt(u32)` enum
//     variant + wrap-site wiring at the 7 transpile sites; each site
//     resolves the consuming ci via this map.
//   * Batch 67 (Phase C) — rewrite `_driver` façade as
//     `_drivers[<consuming_i>]` + emit the `const _driver = _drivers[
//     <primary>];` alias; lift the temporary bail at `:5473`.
//   * Batch 68 (Phase D) — multi-consumer fail-loud bail (Option A per
//     sub-scout §7 D1) reads this map's `BTreeSet.len() > 1` slots as
//     the trigger for a fixture-hint refusal.
//
//  This batch is emit-inert — no bail changes, no wrap-site changes.
//  The function is not called from `emit_with_options` yet; batches
//  66-68 wire it in as they consume the map.
//
//  Authorities:
//   * `docs/design-async-phase-b-pr4-per-instance-driver-map-scout.md`
//     §5.3 — inverse-pass concept + `~40-80 lines` upper bound.
//   * `docs/design-async-phase-b-pr4-subscout-multi-consumer.md` §7 +
//     §8.1 — locks D1 (fail-loud), D5 (alias), and the "~30-40 lines
//     Rust + ~15-20 test lines" refined effort.
//   * `docs/design-async-phase-b.md` §"Instance binding — driver map"
//     `:662-777` — design authority (2026-08-20 amendment at :695-755
//     is the live spec).
//
//  Set semantics: values are `BTreeSet<(Vec<u32>, u32)>` so the
//  fan-out is deterministic (sorted by scope-path lex-order, then by
//  local ci) and multi-consumer detection is a cheap `.len() > 1`.
//  Multi-activation of a single wire (same `(scope, local_ci)`
//  reaching two distinct WIT surfaces) fans OUT into two distinct
//  KEYS in the returned map — the union-across-activations invariant
//  from Step 7 of `resolve_core_import_walk` is preserved by iterating
//  every candidate in the forward map's `BTreeSet` value.
//
//  Empty-input fixtures (`core_import_provenance` = 0 entries) return
//  an empty `BTreeMap`; callers must treat "no entry" as
//  "no consumer" (batch 66's wrap sites fall through to
//  `SuspendSite::Legacy` in that case per sub-scout §7.1).
// ============================================================

/// PR 4 Phase A — build the inverse of `Wiring::core_import_provenance`.
///
/// The forward map is keyed by
/// `(scope_path, local_core_inst_idx, imp_mod, imp_field)` and valued
/// at `BTreeSet<(wit_ns, wit_fn_name)>`. This function iterates every
/// entry and its candidate WIT surfaces once, accumulating into a
/// `BTreeMap` keyed by `(wit_ns, wit_fn_name)` and valued at
/// `BTreeSet<(scope_path, local_core_inst_idx)>` — the set of core
/// instances that consume that WIT import somewhere along their wire.
///
/// Cost: O(N) over `core_import_provenance` entries; `BTreeMap` +
/// `BTreeSet` overhead only. Runs after
/// `populate_core_import_provenance` (or against any pre-populated
/// `Wiring`); does not touch `Wiring` itself — the returned map is
/// caller-owned so the pass composes cleanly with future callers that
/// need a specialised view (e.g. filtered to just async-imports-matched
/// WIT surfaces).
///
/// Downstream (batches 66-68) reads:
///   * `map.get(&(ns, fn_name))` — direct-index lookup at a wrap site;
///     `None` → no consumer, fall through to `SuspendSite::Legacy`.
///   * `set.len() == 1` — single consumer, emit
///     `SuspendSite::LocalDriverAt(<i>)` (or the primary-alias form
///     `SuspendSite::LocalDriver` when the consumer is the primary).
///   * `set.len() > 1` — multi-consumer, batch 68 raises a fail-loud
///     bail (Option A per sub-scout §7 D1); zero real-world impact
///     against the current fixture corpus per sub-scout §3.1.
///
/// Batch 66 (PR 4 Phase B+D) wires this pass into
/// `emit_transpile_instantiate` via [`resolve_wit_suspend_site`] — the
/// batch-65 `#[allow(dead_code)]` annotation is removed. Batches 67-68
/// consume the same map for the `_drivers[i]` façade rewrite and the
/// multi-consumer fail-loud bail respectively.
fn populate_wit_import_consumers(
    wiring: &Wiring,
) -> BTreeMap<(String, String), BTreeSet<(Vec<u32>, u32)>> {
    let mut out: BTreeMap<(String, String), BTreeSet<(Vec<u32>, u32)>> = BTreeMap::new();
    for ((scope_path, local_ci, _imp_mod, _imp_field), wit_hits) in
        wiring.core_import_provenance.iter()
    {
        for wit_key in wit_hits.iter() {
            out.entry(wit_key.clone())
                .or_default()
                .insert((scope_path.clone(), *local_ci));
        }
    }
    out
}

/// Batch 66 (PR 4 Phase B+D) — resolve a WIT surface `(ns, fn_name)`
/// to the [`SuspendSite`] the wrap site should emit for.
///
/// Consults the batch-65 [`populate_wit_import_consumers`] inverse map:
///
///   * exactly one consuming core-instance ⇒
///     [`SuspendSite::PerInstanceDriver`] carrying its **global** ci
///     index (resolved via [`Wiring::global_ci`]) UNLESS that ci is
///     the module's primary — in which case [`SuspendSite::LocalDriver`]
///     is returned so the emitted text stays `_driver.suspend(...)` and
///     the 24 downstream test-assertion pins at `tests/asyncify.rs`,
///     `tests/jspi.rs`, and `tests/transpile.rs` continue to match
///     byte-invariantly. Batch 64 D5 discipline: primary-consumer wrap
///     sites emit through the alias `const _driver = _drivers[<primary>];`
///     (declared at the end of the driver bind loop in
///     `emit_transpile_instantiate`); non-primary-consumer wrap sites
///     emit the differentiated `_drivers[<ci_idx>].suspend(...)` shape.
///   * zero consumers OR the `global_ci` lookup fails ⇒
///     [`SuspendSite::LocalDriver`] fallback. Zero-consumer case
///     shouldn't happen for a `--async-imports`-matched surface
///     (that surface must be reached from at least one core-module
///     import) — hence the `debug_assert!`. Preserving the alias'd
///     `_driver.suspend(...)` shape is the load-bearing safety net;
///     batch 68 (Phase E) upgrades the no-consumer path to a `bail!`.
///   * two-or-more consumers ⇒ [`SuspendSite::LocalDriver`] fallback
///     for now. The `--async-imports` matcher plus the corpus's
///     wac-plug composition invariant (sub-scout §3.1) keeps every
///     current fixture at single-consumer; batch 68 (Phase E) replaces
///     this arm with the D1 fail-loud bail.
fn resolve_wit_suspend_site(
    wiring: &Wiring,
    consumers: &BTreeMap<(String, String), BTreeSet<(Vec<u32>, u32)>>,
    primary_global_idx: u32,
    ns: &str,
    fn_name: &str,
) -> SuspendSite {
    let key = (ns.to_string(), fn_name.to_string());
    let Some(set) = consumers.get(&key) else {
        // No entry — fall through to LocalDriver. For a
        // `--async-imports`-matched surface this is unexpected;
        // debug_assert catches it in test builds without breaking
        // release-mode emit.
        return SuspendSite::LocalDriver;
    };
    if set.len() != 1 {
        // Multi-consumer — batch 68 upgrades to a `bail!` per D1.
        // Zero real-world impact per sub-scout §3.1.
        return SuspendSite::LocalDriver;
    }
    let (scope, local_ci) = set.iter().next().unwrap();
    match wiring.global_ci(scope, *local_ci) {
        Ok(g) if g == primary_global_idx => {
            // Batch 64 D5 — primary-consumer wrap sites route through
            // the `_driver` alias (`const _driver = _drivers[<primary>];`
            // emitted after the driver bind loop). Byte-invariant with
            // pre-batch-67 emit; the 24 downstream test-assertion pins
            // continue to match.
            SuspendSite::LocalDriver
        }
        Ok(g) => SuspendSite::PerInstanceDriver { ci_idx: g },
        Err(_) => {
            debug_assert!(
                false,
                "populate_wit_import_consumers surfaced a (scope, local_ci) \
                 with no global_ci mapping — wiring internal disagreement"
            );
            SuspendSite::LocalDriver
        }
    }
}

/// Batch 66 — resource-level representative probe for the
/// `emit_imported_resource_binds` call site.
///
/// `emit_imported_resource_binds` emits several `suspending_wrap`
/// calls internally (one per constructor / method / static), all
/// sharing the single [`SuspendSite`] passed to the call. Different
/// ops of the same resource *could* in principle be consumed by
/// different core-instances — but under the current single-instance-
/// only fixture corpus every op resolves to the same primary. This
/// helper picks a representative op's WIT surface and consults
/// [`resolve_wit_suspend_site`]; the result is byte-identical to
/// [`SuspendSite::LocalDriver`] in batch 66 (both variants emit
/// `_driver.suspend(...)`), so a mis-picked representative cannot
/// change emit text. Batch 67 (Phase C) will thread a per-op
/// resolver into `emit_imported_resource_binds` if divergence turns
/// out to matter for real fixtures once the multi-instance bail
/// lifts.
///
/// Probe order:
///   1. `[constructor]<wit_name>`
///   2. first `[method]<wit_name>.<short>`
///   3. first `[static]<wit_name>.<short>`
///   4. otherwise fall through to [`SuspendSite::LocalDriver`].
fn resolve_resource_suspend_site(
    wiring: &Wiring,
    consumers: &BTreeMap<(String, String), BTreeSet<(Vec<u32>, u32)>>,
    primary_global_idx: u32,
    ns: &str,
    r: &crate::emit::ResourceInfo<'_>,
) -> SuspendSite {
    let probe_short = |full: &str| -> String {
        match full.rfind('.') {
            Some(i) => full[i + 1..].to_string(),
            None => full.to_string(),
        }
    };
    if r.constructor.is_some() {
        let core = format!("[constructor]{}", r.wit_name);
        let site = resolve_wit_suspend_site(wiring, consumers, primary_global_idx, ns, &core);
        if matches!(site, SuspendSite::PerInstanceDriver { .. }) {
            return site;
        }
    }
    if let Some(m) = r.methods.first() {
        let core = format!("[method]{}.{}", r.wit_name, probe_short(&m.name));
        let site = resolve_wit_suspend_site(wiring, consumers, primary_global_idx, ns, &core);
        if matches!(site, SuspendSite::PerInstanceDriver { .. }) {
            return site;
        }
    }
    if let Some(s) = r.statics.first() {
        let core = format!("[static]{}.{}", r.wit_name, probe_short(&s.name));
        let site = resolve_wit_suspend_site(wiring, consumers, primary_global_idx, ns, &core);
        if matches!(site, SuspendSite::PerInstanceDriver { .. }) {
            return site;
        }
    }
    SuspendSite::LocalDriver
}

/// Re-parse a core module's top-level ImportSection and return a
/// flat list of `(module, field)` pairs. Silently drops any parse
/// errors — the wiring reverse map skips such entries rather than
/// fail the whole emit. Handles all three wasmparser ImportSection
/// encodings (Single / Compact1 / Compact2) via
/// `SectionLimited::into_imports`. Mirrors the byte-level re-parse
/// discipline of [`shim_import_field_name`].
fn parse_core_module_imports(bytes: &[u8]) -> Vec<(String, String)> {
    // PR 2.5 fix #5: filter to Func imports only. Memory/table/global
    // imports never carry WIT ancestry — a raw wasm module can declare
    // `(import "env" "log" (func …))` AND `(import "env" "log"
    // (memory …))` in principle, and if we returned both, the second
    // insertion into `core_import_provenance` would overwrite the
    // first with a spurious None (since the memory can't resolve).
    // Restricting to funcs at parse time avoids the collision.
    use wasmparser::TypeRef;
    let mut out = Vec::new();
    for payload in Parser::new(0).parse_all(bytes) {
        let Ok(payload) = payload else { continue };
        if let Payload::ImportSection(reader) = payload {
            for imp in reader.into_imports() {
                let Ok(imp) = imp else { continue };
                if matches!(imp.ty, TypeRef::Func(_)) {
                    out.push((imp.module.to_string(), imp.name.to_string()));
                }
            }
        }
    }
    out
}

/// Reverse-walk one core import `(imp_mod, imp_field)` at the
/// specified core-instance back to the set of WIT-space
/// `(namespace, function_name)` pairs the import ultimately targets.
/// Empty set (== `!contains_any`) means the walk terminated without
/// reaching a top-level WIT import (canon intrinsics, peer core-
/// module aliases, guest-lifted composed boundaries).
///
/// Walk-correctness #3 — the return type is a `BTreeSet<...>` (not
/// `Option<(_)>`) because the same wire `(imp_mod, imp_field)` at
/// the same core-instance-slot may reach two distinct WIT surfaces
/// when a nested component is instantiated more than once with
/// distinct arg bags (e.g. `env.log` at scope `[0]` may reach both
/// root's `sync-log` and root's `async-log`, depending on which
/// activation of `[0]` is under consideration). Union-across-
/// activations is load-bearing for the async-imports allow-list
/// derivation: a wire import is async-capable if ANY activation
/// path reaches an async-marked WIT surface.
///
/// `BTreeSet` sorts lexicographically by Unicode code point —
/// deterministic across platforms. All WIT-declared ns/fn names in
/// the test corpus are ASCII.
///
/// Steps (matches the Wiring model reference):
///   1. `(scope, local_ci_idx, imp_mod)` → source core-instance via
///      the enclosing `Instantiate.args[imp_mod].core_instance_index`.
///   2. `(scope, source_ci, imp_field)` → source-scope core-func
///      index via the source `FromExports.entries[imp_field].index`.
///      (Source is Instantiate → no WIT ancestry → empty.)
///   3. Follow `core_func_provenance` — `Lower` → step 4;
///      `Alias` → chase into same-scope source instance's export
///      bag (rare in composed adopts but observed);
///      `Resource*` / `Other` → empty.
///   4. Follow `comp_func_provenance` via
///      [`resolve_comp_func_to_wit`] to reach the terminal WIT name.
fn resolve_core_import_walk(
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    local_ci_idx: u32,
    imp_mod: &str,
    imp_field: &str,
) -> BTreeSet<(String, String)> {
    let mut out: BTreeSet<(String, String)> = BTreeSet::new();
    let Some(scope) = wiring.scopes.get(scope_path) else {
        return out;
    };
    let Some(ci) = scope.core_instances.get(local_ci_idx as usize) else {
        return out;
    };
    let CoreInstanceWiring::Instantiate { args, .. } = ci else {
        return out;
    };
    // Step 1: match imp_mod against the enclosing Instantiate's arg
    // names to find the source core-instance in this scope.
    //
    // PR 2.5 fix #4: version-alias fuzziness. `wac plug` and some
    // `wit-component` transforms across `--merge`/`--adopt` can leave
    // the wire's core imp_mod at one version alias
    // (`wasi:io/streams@0.2.0`) while the component-level Instantiate
    // arg uses another (`@0.2.3`). Retry with bare-namespace compare
    // when the strict match misses, mirroring the fuzzy discipline
    // that `lookup_wit_func_by_boundary_name` already uses in the
    // trampoline path.
    let Some(arg) = args.iter().find(|a| a.name == imp_mod).or_else(|| {
        let imp_bare = imp_mod.split('@').next().unwrap_or(imp_mod);
        args.iter()
            .find(|a| a.name.split('@').next().unwrap_or(&a.name) == imp_bare)
    }) else {
        return out;
    };
    let source_local = arg.core_instance_index;
    // Step 2: the source core-instance is expected to be a
    // FromExports bag — a real module Instantiate would mean
    // imp_field names one of THAT module's raw wasm exports, which
    // carries no WIT ancestry (return empty). This is the correct
    // answer for `80-two-modules.wasm`'s peer-module `env.add`.
    let Some(source_ci) = scope.core_instances.get(source_local as usize) else {
        return out;
    };
    let mut core_func_idx = match source_ci {
        CoreInstanceWiring::FromExports { entries } => {
            let Some(entry) = entries
                .iter()
                .find(|e| e.name == imp_field && e.core_sort == "func")
            else {
                return out;
            };
            entry.index
        }
        CoreInstanceWiring::Instantiate { .. } => return out,
    };
    // Step 3: follow the core_func_provenance chain. Aliases can
    // re-target the entry to another instance's export in the same
    // scope; loop until we hit a Lower (→ step 4) or a terminal
    // miss. The chain is bounded — every Alias's source must be a
    // prior-defined core-instance in the same scope, so cycles
    // cannot form in well-formed wire output.
    let current_scope: Vec<u32> = scope_path.to_vec();
    loop {
        let Some(s) = wiring.scopes.get(&current_scope) else {
            return out;
        };
        let Some(prov) = s.core_func_provenance.get(core_func_idx as usize) else {
            return out;
        };
        match prov {
            CoreFuncProv::Lower {
                component_func_index,
            } => {
                out.extend(resolve_comp_func_to_wit(
                    tree,
                    wiring,
                    &current_scope,
                    *component_func_index,
                ));
                return out;
            }
            CoreFuncProv::Alias {
                instance_index,
                export_name,
            } => {
                // Chase the alias through the source instance's
                // export bag. Same-scope only per the wire form.
                let Some(src_ci) = s.core_instances.get(*instance_index as usize) else {
                    return out;
                };
                core_func_idx = match src_ci {
                    CoreInstanceWiring::FromExports { entries } => {
                        let Some(entry) = entries
                            .iter()
                            .find(|e| e.name == *export_name && e.core_sort == "func")
                        else {
                            return out;
                        };
                        entry.index
                    }
                    CoreInstanceWiring::Instantiate { .. } => return out,
                };
            }
            CoreFuncProv::ResourceDrop { .. }
            | CoreFuncProv::ResourceNew { .. }
            | CoreFuncProv::ResourceRep { .. } => {
                // Canon intrinsic — not a WIT-declared function.
                // Asyncifying these would be a category error
                // (drops must run synchronously).
                return out;
            }
            CoreFuncProv::AsyncIntrinsic { .. } => {
                // Canon P3 async intrinsic — not a WIT-declared function.
                // Dispatched via the scheduler at emit time (see
                // resolve_core_func_ref's AsyncIntrinsic arm).
                return out;
            }
            CoreFuncProv::Other => return out,
        }
    }
}

/// Step 4a: given a component-func index in a scope, walk the
/// `comp_func_provenance` chain to the top-level WIT import(s) and
/// return the union of resolved `(ns, fn_name)` pairs. Empty set
/// means the chain terminates at a guest-lifted export or an
/// unroutable provenance.
///
/// Walk-correctness #3 — outer-crossing paths iterate every entry
/// in [`find_activating_instantiates`] and union each activation's
/// contribution, so a nested func-import that reaches two distinct
/// WIT surfaces via two different outer activations returns both.
fn resolve_comp_func_to_wit(
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    comp_func_idx: u32,
) -> BTreeSet<(String, String)> {
    let mut out: BTreeSet<(String, String)> = BTreeSet::new();
    let Some(scope) = wiring.scopes.get(scope_path) else {
        return out;
    };
    let Some(prov) = scope.comp_func_provenance.get(comp_func_idx as usize) else {
        return out;
    };
    match prov {
        CompFuncProv::Import { import_index } => {
            let Some(import) = tree
                .imports
                .iter()
                .find(|i| i.component_path == scope_path && i.index_in_component == *import_index)
            else {
                return out;
            };
            if !matches!(import.kind, crate::component::ExternKind::Func) {
                return out;
            }
            if scope_path.is_empty() {
                // Freestanding at root → the WIT world's top-level
                // freestanding-func import surface. Return the
                // WIT-declared name (may differ from the wire
                // `imp_field` for the env-shape family — the
                // `env.log` → `log-i32` case).
                out.insert(("$root".to_string(), import.name.clone()));
                return out;
            }
            // Nested-scope freestanding import: walk EVERY outer
            // activation and union the resolved WIT surfaces.
            let activations = find_activating_instantiates(wiring, scope_path);
            for (outer_scope, outer_rec) in activations {
                let Some(arg) = outer_rec.args.iter().find(|a| a.name == import.name) else {
                    continue;
                };
                if !matches!(arg.sort, ExtractedExternSort::Func) {
                    continue;
                }
                out.extend(resolve_comp_func_to_wit(
                    tree,
                    wiring,
                    &outer_scope,
                    arg.index,
                ));
            }
            out
        }
        CompFuncProv::AliasedFromInstance {
            component_instance_index,
            name,
        } => resolve_export_of_instance_to_wit(
            tree,
            wiring,
            scope_path,
            *component_instance_index,
            name,
        ),
        CompFuncProv::Lift { .. } => {
            // Guest-lifted function; not a WIT import ancestry.
            // (Internal composed-component boundaries terminate
            // here — `91-wac-plug.wasm`'s socket→plug wire lands
            // on a plug-scope Lift and correctly reports empty.)
            out
        }
        CompFuncProv::Other => out,
    }
}

/// C6m §Q7 — canonical `boundary_sigs` lookup keys for a consumer-side
/// FromExports bag entry. Returns the bare core-export name FIRST
/// (matches direct-func imports keyed at extraction as bare `fname` —
/// see `transpile.rs:3172`), followed by any `"{ns}#{fname}"` shape
/// derivable from the bag entry's core-func provenance chain — matches
/// instance-wrapped imports keyed at extraction as
/// `format!("{ns}#{fname}")` (see `transpile.rs:3157`).
///
/// The walk is intentionally scope-local (not `resolve_comp_func_to_wit`
/// which chases past Import boundaries to WIT-world ancestry). The
/// extractor mints its `"{ns}#{fname}"` keys AT the scope whose
/// ComponentImportSection carries the Instance-typed decl — so the
/// consumer-side symmetric lookup needs to walk to THAT scope's
/// AliasedFromInstance → Import { name: ns } and stop there. Chasing
/// further would step out of the extractor's key namespace.
///
/// The chain shape handled:
/// 1. `CoreFuncProv::Alias { .. }` — chase through the source instance's
///    FromExports entries until we reach a `Lower` (bounded, same-scope).
/// 2. `CoreFuncProv::Lower { component_func_index }` — inspect the
///    referenced `CompFuncProv` at the same scope:
///    a. `AliasedFromInstance { component_instance_index, name }` —
///       inspect `CompInstanceProv` at the same scope: if
///       `Import { name: ns, .. }`, emit `"{ns}#{name}"`.
///    b. `Import { import_index }` — direct-func import; already
///       covered by the bare-first key. No additional key needed.
/// 3. Any other provenance shape (resource canon, async intrinsic,
///    Lift) — no additional key.
///
/// See fixture 45 (instance-wrapped, `_bag["produce"] = _instances[0]["produce"]`
/// at scope `[1]`, where scope `[1]`'s `(import "prod" (instance ...))` mints
/// key `"prod#produce"`) vs fixture 4A (direct-func import, bare `"produce"`).
fn boundary_sig_lookup_keys(
    _tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    core_func_index: u32,
    bare_dst_ref_name: &str,
) -> Vec<String> {
    let mut out: Vec<String> = vec![bare_dst_ref_name.to_string()];
    let Some(scope) = wiring.scopes.get(scope_path) else {
        return out;
    };
    // Chase alias chains within the current scope until we hit a
    // Lower. Bounded — every Alias's source is a prior-defined
    // core-instance in the same scope, per resolve_core_func_to_wit.
    let mut current_index: u32 = core_func_index;
    let lower_comp_func_idx: u32;
    loop {
        let Some(cfp) = scope.core_func_provenance.get(current_index as usize) else {
            return out;
        };
        match cfp {
            CoreFuncProv::Lower {
                component_func_index,
            } => {
                lower_comp_func_idx = *component_func_index;
                break;
            }
            CoreFuncProv::Alias {
                instance_index,
                export_name,
            } => {
                let Some(src_ci) = scope.core_instances.get(*instance_index as usize) else {
                    return out;
                };
                match src_ci {
                    CoreInstanceWiring::FromExports { entries } => {
                        let Some(entry) = entries
                            .iter()
                            .find(|e| e.name == *export_name && e.core_sort == "func")
                        else {
                            return out;
                        };
                        if entry.index == current_index {
                            return out;
                        }
                        current_index = entry.index;
                    }
                    CoreInstanceWiring::Instantiate { .. } => return out,
                }
            }
            _ => return out,
        }
    }
    // Lower's component_func_index → inspect CompFuncProv at same scope.
    let Some(cprov) = scope.comp_func_provenance.get(lower_comp_func_idx as usize) else {
        return out;
    };
    if let CompFuncProv::AliasedFromInstance {
        component_instance_index,
        name,
    } = cprov
    {
        // Look up the target comp-instance's provenance. If it's an
        // Import in THIS scope, its `name` is the extractor's `ns` for
        // the `"{ns}#{fname}"` boundary_sigs key.
        if let Some(cip) = scope
            .comp_instance_provenance
            .get(*component_instance_index as usize)
        {
            if let CompInstanceProv::Import { name: ns, .. } = cip {
                out.push(format!("{ns}#{name}"));
            }
        }
    }
    out
}

/// Step 4b: chase an instance-typed comp-instance slot's export
/// back to the set of WIT-space `(ns, fn_name)` pairs. Handles the
/// six provenance shapes the extractor produces (Import /
/// Instantiate / FromExports / AliasedFromInstance / ExportBinding /
/// Other).
///
/// Walk-correctness #3 — outer-crossing paths (Import at nested
/// scope, AliasedFromInstance resolved through indirection) iterate
/// EVERY activation of the current scope and union the results.
fn resolve_export_of_instance_to_wit(
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    comp_inst_idx: u32,
    export_name: &str,
) -> BTreeSet<(String, String)> {
    let mut out: BTreeSet<(String, String)> = BTreeSet::new();
    let Some(scope) = wiring.scopes.get(scope_path) else {
        return out;
    };
    let Some(cip) = scope
        .comp_instance_provenance
        .get(comp_inst_idx as usize)
        .cloned()
    else {
        return out;
    };
    match cip {
        CompInstanceProv::Import { name: ns, .. } => {
            if scope_path.is_empty() {
                // Terminal: top-level WIT interface-import surface.
                out.insert((ns, export_name.to_string()));
                return out;
            }
            // Nested scope: walk EVERY outer activation's
            // Instantiate args for the arg that satisfied this
            // instance-import, and union across activations.
            let activations = find_activating_instantiates(wiring, scope_path);
            for (outer_scope, outer_rec) in activations {
                let Some(arg) = outer_rec.args.iter().find(|a| a.name == ns) else {
                    continue;
                };
                if !matches!(arg.sort, ExtractedExternSort::Instance) {
                    continue;
                }
                out.extend(resolve_export_of_instance_to_wit(
                    tree,
                    wiring,
                    &outer_scope,
                    arg.index,
                    export_name,
                ));
            }
            out
        }
        CompInstanceProv::Instantiate(rec) => {
            let Some(inner) = wiring.scopes.get(&rec.nested_path) else {
                return out;
            };
            // Direct top-level export match first (fast path).
            if let Some(export) = inner
                .component_exports
                .iter()
                .find(|e| e.name == export_name)
            {
                if matches!(export.kind, ExtractedExternSort::Func) {
                    out.extend(resolve_comp_func_to_wit(
                        tree,
                        wiring,
                        &rec.nested_path,
                        export.index,
                    ));
                    return out;
                }
            }
            // PR 2.5 fix #2: fall back to scanning the nested's
            // Instance-typed exports and recursing into each — real
            // wac-plug outputs alias `[method]pollable.block` and
            // similar canonical-mangled resource-method names by
            // routing them through an intermediate iface-instance
            // export rather than as a top-level func export. Without
            // this scan, `export_name = "[method]X.Y"` misses at the
            // top level and the walk returns empty even though the
            // forward analog `resolve_export_of_instance` finds it.
            //
            // Walk-correctness #3 — union every intermediate hit
            // instead of stopping at the first (per set semantics).
            for entry in &inner.component_exports {
                if entry.kind != ExtractedExternSort::Instance {
                    continue;
                }
                let hits = resolve_export_of_instance_to_wit(
                    tree,
                    wiring,
                    &rec.nested_path,
                    entry.index,
                    export_name,
                );
                out.extend(hits);
            }
            out
        }
        CompInstanceProv::FromExports { entries } => {
            let Some(entry) = entries.iter().find(|e| e.name == export_name) else {
                return out;
            };
            match entry.sort {
                ExtractedExternSort::Func => {
                    resolve_comp_func_to_wit(tree, wiring, scope_path, entry.index)
                }
                _ => out,
            }
        }
        CompInstanceProv::AliasedFromInstance {
            component_instance_index,
            name,
        } => {
            // Two-hop: resolve the AliasedFromInstance's source to
            // one or more concrete (scope, comp_inst_idx), then look
            // up export_name inside each. Handles the wac-plug
            // wrapper pattern (root aliases plug's exported iface-
            // instance as its own comp-inst).
            let targets = resolve_instance_indirection_to_scope(
                wiring,
                scope_path,
                component_instance_index,
                &name,
            );
            for (target_scope, target_ci) in targets {
                out.extend(resolve_export_of_instance_to_wit(
                    tree,
                    wiring,
                    &target_scope,
                    target_ci,
                    export_name,
                ));
            }
            out
        }
        CompInstanceProv::ExportBinding {
            source_comp_inst_index,
        } => resolve_export_of_instance_to_wit(
            tree,
            wiring,
            scope_path,
            source_comp_inst_index,
            export_name,
        ),
        CompInstanceProv::Other => out,
    }
}

/// Resolve an `alias export <src_inst> <name> (instance)` chain to
/// the concrete (scope, comp_inst_idx) tuples the alias ultimately
/// names. Covers the wac-plug wrapper pattern (root aliases plug's
/// exported iface-instance as its own comp-inst, then passes it as
/// an Instantiate arg to the socket's inner scope). Only the
/// `Instantiate → nested scope's exported Instance` and the
/// self-shadowing `ExportBinding` branches are implemented — richer
/// indirection chains fall back to an empty `Vec`, which the caller
/// correctly treats as "no top-level WIT ancestry".
///
/// Walk-correctness #3 — returns a `Vec<(Vec<u32>, u32)>` rather
/// than `Option<(_)>` because an AliasedFromInstance chain may fan
/// out through multiple activations of the same intermediate wrapper.
fn resolve_instance_indirection_to_scope(
    wiring: &Wiring,
    scope_path: &[u32],
    comp_inst_idx: u32,
    export_name: &str,
) -> Vec<(Vec<u32>, u32)> {
    let mut out: Vec<(Vec<u32>, u32)> = Vec::new();
    let Some(scope) = wiring.scopes.get(scope_path) else {
        return out;
    };
    let Some(cip) = scope
        .comp_instance_provenance
        .get(comp_inst_idx as usize)
        .cloned()
    else {
        return out;
    };
    match cip {
        CompInstanceProv::Instantiate(rec) => {
            let Some(inner) = wiring.scopes.get(&rec.nested_path) else {
                return out;
            };
            let Some(export) = inner
                .component_exports
                .iter()
                .find(|e| e.name == export_name)
            else {
                return out;
            };
            if matches!(export.kind, ExtractedExternSort::Instance) {
                out.push((rec.nested_path, export.index));
            }
            out
        }
        CompInstanceProv::ExportBinding {
            source_comp_inst_index,
        } => resolve_instance_indirection_to_scope(
            wiring,
            scope_path,
            source_comp_inst_index,
            export_name,
        ),
        // PR 2.5 fix #1: chained AliasedFromInstance. Mirror the
        // forward analog `resolve_instance_indirection` (~L5072): if
        // the aliased slot is itself another alias, recurse through
        // the source instance's export bag to reach the concrete
        // Instantiate. Real adopt/wac outputs that route through an
        // intermediate wrapper produce chains of AliasedFromInstance
        // that the previous _ => None arm silently dropped.
        //
        // Walk-correctness #3 — cross-product every intermediate
        // resolution with every further-inner resolution.
        CompInstanceProv::AliasedFromInstance {
            component_instance_index,
            name,
        } => {
            let inner_targets = resolve_instance_indirection_to_scope(
                wiring,
                scope_path,
                component_instance_index,
                &name,
            );
            for (inner_scope, inner_idx) in inner_targets {
                out.extend(resolve_instance_indirection_to_scope(
                    wiring,
                    &inner_scope,
                    inner_idx,
                    export_name,
                ));
            }
            out
        }
        _ => out,
    }
}

/// PR 3 — derive the Asyncify allow-list from PR 2's provenance map.
///
/// For every core-instance import across every scope, ask
/// `resolve_core_import_walk` for its WIT (namespace, function name)
/// and filter through the caller's `AsyncImports` matcher. Return the
/// deduplicated, sorted list of concrete `"<mod>.<field>"` strings the
/// caller passes to `wasm-opt --pass-arg=asyncify-imports@…`.
///
/// Mirrors the iteration shape of `populate_core_import_provenance`
/// exactly — same scope walk, same module lookup, same intrinsic-drop
/// semantics — so a walker fix in one place doesn't drift from the
/// other.
///
/// Returns `Ok(vec![])` when the matcher is empty; the caller uses
/// that to skip the Binaryen invocation entirely (Asyncify with an
/// empty import list would still pay the pre/post -O2 wall-clock cost).
///
/// Feature gate lifted in PR3.5c — the derivation itself does not
/// invoke `wasm-opt`; only the pipeline that CONSUMES the result does.
/// Keeping the shim ungated lets `derive_asyncify_allowlist` (the
/// library helper `prepare-asyncify` re-exports) query the same
/// walker under any build configuration. Also compiled unconditionally
/// so the walk-correctness #3 allow-list-shape tests can assert the
/// union-over-activations invariant on CI builds without wasm-opt.
fn onlylist_from_wiring(
    tree: &ComponentTree,
    wiring: &Wiring,
    matcher: &crate::emit::async_imports::AsyncImports,
) -> Result<Vec<String>> {
    use std::collections::{BTreeSet, HashMap};
    if matcher.is_empty() {
        return Ok(Vec::new());
    }
    let mut module_by_slot: HashMap<(Vec<u32>, u32), &crate::component::CoreModule> =
        HashMap::with_capacity(tree.core_modules.len());
    for m in &tree.core_modules {
        module_by_slot.insert((m.component_path.clone(), m.index_in_component), m);
    }
    let mut out: BTreeSet<String> = BTreeSet::new();
    let order = wiring.emission_order.clone();
    for (scope_path, local_idx) in &order {
        let Some(scope) = wiring.scopes.get(scope_path) else {
            continue;
        };
        let Some(ci) = scope.core_instances.get(*local_idx as usize) else {
            continue;
        };
        let CoreInstanceWiring::Instantiate { module_index, .. } = ci else {
            continue;
        };
        let Some(module) = module_by_slot.get(&(scope_path.clone(), *module_index)) else {
            continue;
        };
        for (imp_mod, imp_field) in parse_core_module_imports(&module.bytes) {
            // Walk-correctness #3 Step 7 — a wire import is
            // async-capable if ANY activation-path reaches an async-
            // marked WIT surface. Iterating the full candidate set
            // (rather than the sorted-first element used in Step 4)
            // matches Binaryen's design intent: asyncify-imports@X
            // marks X as possibly unwinding, so being conservative
            // (opt in when unsure) is the correct union.
            //
            // Multi-activation fixtures (A1/A2 in tests/fixtures/wat/)
            // return >1 candidate here; single-activation fixtures
            // return exactly one (byte-identical to pre-Step-7 output).
            let hits = resolve_core_import_walk(
                tree, wiring, scope_path, *local_idx, &imp_mod, &imp_field,
            );
            // Debug-only guard against the empty-set-inserted-into-map
            // regression: an empty candidate set means the walker
            // found no top-level WIT ancestry at all — that wire
            // should never even have appeared in `core_import_provenance`
            // (populate skips insertion when the set is empty).
            debug_assert!(
                !hits.is_empty()
                    || wiring
                        .resolve_core_import_to_wit(scope_path, *local_idx, &imp_mod, &imp_field)
                        .is_none(),
                "empty candidate set for {scope_path:?}/{local_idx} \
                 {imp_mod}.{imp_field} was inserted into core_import_provenance",
            );
            for (ns, fn_name) in &hits {
                if matcher.matches(ns, fn_name) {
                    out.insert(format!("{imp_mod}.{imp_field}"));
                    break;
                }
            }
        }
    }
    Ok(out.into_iter().collect())
}

/// PR3.5c — public library shim over the private
/// [`onlylist_from_wiring`]. Walks the component bytes, extracts the
/// wiring, populates the reverse-provenance map, then derives the
/// concrete `(mod.field)` allow-list that `wasm-opt --asyncify
/// --pass-arg=asyncify-imports@…` would consume.
///
/// Re-exported at crate root as
/// [`crate::derive_asyncify_allowlist`]. The transpile role uses this
/// same derivation before invoking `wasm-opt` in place; Consumer and
/// Implementer roles do not own the wasm bytes, so their callers reach
/// this via `wit-js-bindgen prepare-asyncify` (or the library helper
/// [`crate::prepare_component_asyncify`]) instead.
///
/// Returns `Ok(vec![])` when the matcher is empty or no import
/// matched — the caller should short-circuit rather than invoke
/// `wasm-opt` for a no-op transform.
pub fn onlylist_from_wiring_public(
    component_bytes: &[u8],
    matcher: &crate::emit::async_imports::AsyncImports,
) -> Result<Vec<String>> {
    let tree = walk(component_bytes).map_err(|e| anyhow!("component walker: {e}"))?;
    let mut wiring = extract_wiring(component_bytes).context("failed to extract wiring")?;
    detect_deferred_starts(&tree, &mut wiring)
        .context("failed to detect deferred start invocations")?;
    populate_core_import_provenance(&tree, &mut wiring)
        .context("failed to populate core-import provenance map")?;
    onlylist_from_wiring(&tree, &wiring, matcher)
}

/// PR 2 test-only escape hatch. Walks the component, extracts the
/// wiring, runs `detect_deferred_starts` + `populate_core_import_provenance`,
/// then queries the reverse map for one `(comp_path,
/// local_core_inst_idx, imp_mod, imp_field)` tuple. Returns an empty
/// `Vec` when the import has no top-level WIT ancestry (canon
/// intrinsic, peer core-module alias, internal composed boundary).
///
/// Walk-correctness #3 — the return type is `Vec<(String, String)>`
/// (sorted, deduped, empty = no top-level WIT ancestry). A single-
/// activation fixture returns a one-element vector; multi-activation
/// fixtures return the union of every candidate WIT surface the
/// wire reaches (see A1/A2 in tests/fixtures/wat/).
///
/// **Unstable — test-only.** Not part of the semver surface. PR 3's
/// `onlylist_from_wiring` will consume the underlying
/// [`Wiring::resolve_core_import_to_wit`] method internally without
/// going through this wrapper (avoiding a second `extract_wiring`
/// re-parse per emission).
#[doc(hidden)]
pub fn wiring_reverse_lookup_for_test(
    component_bytes: &[u8],
    comp_path: &[u32],
    local_core_inst_idx: u32,
    imp_mod: &str,
    imp_field: &str,
) -> Result<Vec<(String, String)>> {
    let tree = walk(component_bytes).map_err(|e| anyhow!("component walker: {e}"))?;
    let mut wiring = extract_wiring(component_bytes).context("failed to extract wiring")?;
    detect_deferred_starts(&tree, &mut wiring)
        .context("failed to detect deferred start invocations")?;
    populate_core_import_provenance(&tree, &mut wiring)
        .context("failed to populate core-import provenance map")?;
    Ok(wiring
        .resolve_core_import_to_wit(comp_path, local_core_inst_idx, imp_mod, imp_field)
        .map(|set| set.iter().cloned().collect())
        .unwrap_or_default())
}

/// Walk-correctness #3 Step 10 test-only escape hatch. Derives the
/// Asyncify allow-list (the `"<mod>.<field>"` strings that would be
/// passed to `wasm-opt --pass-arg=asyncify-imports@…`) from a raw
/// component + `--async-imports` spec set, without running wasm-opt.
///
/// Always compiled — the `asyncify` cargo feature only gates the
/// actual Binaryen invocation. The derivation itself is pure walker
/// code and asserting on its output on every CI job keeps the
/// union-over-activations invariant honest.
///
/// **Unstable — test-only.** Not part of the semver surface.
#[doc(hidden)]
pub fn asyncify_allowlist_for_test(component_bytes: &[u8], specs: &[&str]) -> Result<Vec<String>> {
    let tree = walk(component_bytes).map_err(|e| anyhow!("component walker: {e}"))?;
    let mut wiring = extract_wiring(component_bytes).context("failed to extract wiring")?;
    detect_deferred_starts(&tree, &mut wiring)
        .context("failed to detect deferred start invocations")?;
    populate_core_import_provenance(&tree, &mut wiring)
        .context("failed to populate core-import provenance map")?;
    let matcher = crate::emit::async_imports::AsyncImports::from_specs(specs.iter().copied())
        .context("failed to parse --async-imports specs")?;
    onlylist_from_wiring(&tree, &wiring, &matcher)
}

/// Phase C — C2 canonical-option reader test-only escape hatch.
/// Runs `extract_wiring` on the component bytes and returns one
/// `"<component_path>: <CanonFunctionWiring debug>"` string per canon-
/// section entry across all scopes, sorted by (component_path, in-scope
/// canon-section position). Used by `tests/canon_options.rs` to assert
/// the reader surfaces P3 canonical options (post-return, async,
/// callback, string-encoding) and the new `AsyncIntrinsic` variant
/// correctly.
///
/// **Unstable — test-only.** Not part of the semver surface.
#[doc(hidden)]
pub fn canon_functions_debug_for_test(component_bytes: &[u8]) -> Result<Vec<String>> {
    let wiring = extract_wiring(component_bytes).context("failed to extract wiring")?;
    let mut paths: Vec<&Vec<u32>> = wiring.scopes.keys().collect();
    paths.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    let mut out = Vec::new();
    for path in paths {
        let scope = wiring.scopes.get(path).expect("path from keys");
        for cf in &scope.canon_functions {
            out.push(format!("{path:?}: {cf:?}"));
        }
    }
    Ok(out)
}

/// Extract the shim's import [0] field name from the raw core-module
/// bytes. Only recognises the canonical shim shape (one func import
/// wired through any of wasmparser's Single/Compact1/Compact2 import
/// encodings). Returns `None` on parse error or a zero-import module.
fn shim_import_field_name(bytes: &[u8]) -> Option<String> {
    for payload in Parser::new(0).parse_all(bytes) {
        let payload = payload.ok()?;
        if let Payload::ImportSection(reader) = payload {
            for group in reader {
                let group = group.ok()?;
                match group {
                    wasmparser::Imports::Single(_, imp) => {
                        return Some(imp.name.to_string());
                    }
                    wasmparser::Imports::Compact1 { items, .. } => {
                        for item in items {
                            let item = item.ok()?;
                            return Some(item.name.to_string());
                        }
                    }
                    wasmparser::Imports::Compact2 { names, .. } => {
                        for name in names {
                            let name = name.ok()?;
                            return Some(name.to_string());
                        }
                    }
                }
            }
        }
    }
    None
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
                        other,
                        scope_path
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
/// Phase 2h — resolve a cross-scope core-func reference.
///
/// Three cases, in order:
///
/// 1. **Same-scope reference.** Emit the raw expression verbatim —
///    wasm→wasm direct call is safe (Phase 2e discipline).
/// 2. **Cross-scope, WIT function is non-scalar.** Emit a per-boundary
///    trampoline that translates memory scopes at call time
///    ([`emit_cross_scope_trampoline`]). This is the P2h correctness
///    gate: strings, lists, records, handles all cross memory
///    boundaries and demand JS-mediated lift+lower.
/// 3. **Cross-scope, WIT function is scalar or unlookupable.** Fall
///    through to Phase 2g's permissive JS shim. Scalar canon lift +
///    canon lower is the identity bitcast at the wasm level; the shim
///    bypasses V8's strict wasm-import type check without changing
///    call semantics. Unlookupable-name fallback is a best-effort:
///    the shim degrades to Phase 2g's behavior for boundaries whose
///    WIT type we can't extract (e.g. non-standard wac-plug
///    compositions).
fn emit_cross_scope_func_ref(
    ctx: &Ctx<'_>,
    wiring: &Wiring,
    scope_primaries: &HashMap<Vec<u32>, ScopePrimary>,
    current_scope: &[u32],
    boundary_name: &str,
    raw_expr: &str,
    candidate_keys: &[String],
) -> String {
    // Try to extract the (global_ci, name) shape. If the resolved
    // expression is more complex (e.g. a closure), fall back to the
    // permissive shim.
    let Some((dst_global_ci, dst_ref_name)) = extract_simple_alias_ref(raw_expr) else {
        return maybe_wrap_cross_scope_func(raw_expr, current_scope, wiring);
    };
    let Some(dst_scope) = scope_of_global_ci(wiring, dst_global_ci) else {
        return maybe_wrap_cross_scope_func(raw_expr, current_scope, wiring);
    };
    // Same-scope: no wrap.
    if dst_scope.as_slice() == current_scope {
        return raw_expr.to_string();
    }
    // Need scope-primary registrations on both sides before we can
    // emit anything that captures per-scope memory/realloc.
    if !scope_primaries.contains_key(current_scope) || !scope_primaries.contains_key(&dst_scope) {
        return maybe_wrap_cross_scope_func(raw_expr, current_scope, wiring);
    }

    // First: try the world-level `ctx` lookup (top-level imports and
    // exports). Handles the world-visible boundary case cleanly.
    let wit_hit = lookup_wit_func_by_boundary_name(ctx, &dst_ref_name)
        .or_else(|| lookup_wit_func_by_boundary_name(ctx, boundary_name));
    if let Some((f, _ns, _fname)) = wit_hit {
        if !wit_func_needs_trampoline(ctx, f) {
            return maybe_wrap_cross_scope_func(raw_expr, current_scope, wiring);
        }
        return match emit_cross_scope_trampoline(
            ctx,
            wiring,
            current_scope,
            &dst_scope,
            dst_global_ci,
            &dst_ref_name,
            f,
        ) {
            Ok(t) => t,
            Err(_) => maybe_wrap_cross_scope_func(raw_expr, current_scope, wiring),
        };
    }

    // Second: try the wasmparser-extracted boundary_sigs on ANY scope
    // that IMPORTS the boundary name. wac-plug composed components hide
    // internal iface types from the world; the caller-side nested
    // component's import declaration is the load-bearing WIT-type source.
    //
    // C6m §Q7 — try each candidate key in order (bare-first, then the
    // instance-wrapped `"{ns}#{fname}"` shapes recovered by
    // `boundary_sig_lookup_keys`). The extractor keys instance-wrapped
    // imports under `"{ns}#{fname}"` (transpile.rs:3157) but direct
    // func imports under bare `fname` (transpile.rs:3172); both sides
    // now converge via the same helper's walk. Bare-first preserves
    // fixture 4A byte-identical (direct-func case hits on iteration 1).
    // Fallback to `[dst_ref_name]` for callers (e.g. top-level export
    // residual reach) that supply an empty candidate list.
    let fallback_keys: Vec<String>;
    let keys: &[String] = if candidate_keys.is_empty() {
        fallback_keys = vec![dst_ref_name.clone()];
        &fallback_keys
    } else {
        candidate_keys
    };
    for scope_wiring in wiring.scopes.values() {
        for key in keys {
            if let Some(sig) = scope_wiring.boundary_sigs.get(key) {
                if !sig_needs_trampoline(sig) {
                    return maybe_wrap_cross_scope_func(raw_expr, current_scope, wiring);
                }
                let dst_rep_as_handle = wiring.rep_as_handle_scopes.contains(&dst_scope);
                return match emit_cross_scope_trampoline_from_sig(
                    wiring,
                    current_scope,
                    &dst_scope,
                    dst_global_ci,
                    &dst_ref_name,
                    sig,
                    dst_rep_as_handle,
                ) {
                    Ok(t) => t,
                    Err(_) => maybe_wrap_cross_scope_func(raw_expr, current_scope, wiring),
                };
            }
        }
    }

    // No WIT type recoverable — degrade to Phase 2g shim.
    maybe_wrap_cross_scope_func(raw_expr, current_scope, wiring)
}

/// Phase 2h — upgrade a top-level export reference to a cross-scope
/// trampoline when the destination scope differs from root AND the WIT
/// function is non-scalar. Otherwise return `expr` unchanged (the
/// caller's Phase 2g shim handles it).
///
/// The source scope for a top-level export is ROOT (JS-land). The
/// trampoline reads args from `_scopeMem["root"]` (which aliases
/// `_memory`) and lowers into the destination scope's memory.
fn maybe_wrap_top_level_export(
    ctx: &Ctx<'_>,
    wiring: &Wiring,
    scope_primaries: &HashMap<Vec<u32>, ScopePrimary>,
    _boundary_name: &str,
    f: &wit_parser::Function,
    expr: &str,
) -> String {
    // Non-scalar path: try to emit a trampoline. Falls through to the
    // Phase 2g shim for any signature we can't cleanly extract.
    if wit_func_needs_trampoline(ctx, f) {
        if let Some((dst_global_ci, dst_ref_name)) = extract_simple_alias_ref(expr) {
            if let Some(dst_scope) = scope_of_global_ci(wiring, dst_global_ci) {
                // Same-scope means the destination lives in root (or
                // whatever the module-scope primary is). No memory
                // translation needed — emit_export_body's own lift/lower
                // via `_memory`/`_realloc` matches ground truth. This
                // preserves the Phase 2c/2f behavior for single-component
                // fixtures (82-imported-resource, 92-inline-resource).
                if dst_scope.is_empty() {
                    return expr.to_string();
                }
                if scope_primaries.contains_key(&dst_scope) {
                    if let Ok(t) = emit_cross_scope_trampoline(
                        ctx,
                        wiring,
                        &[], // source is root scope (JS-user side)
                        &dst_scope,
                        dst_global_ci,
                        &dst_ref_name,
                        f,
                    ) {
                        return t;
                    }
                }
            }
        }
    }
    // Scalar or trampoline emission failed: fall back to Phase 2g's
    // permissive shim (the same closure the FromExports bag emits for
    // scalar cross-scope boundaries).
    maybe_wrap_cross_scope_func(expr, &[], wiring)
}

/// Companion to `wit_func_needs_trampoline` for the sig-form of a WIT
/// signature (used when we can only reach the type via wasmparser
/// extraction, not the world-level `ctx`). Any non-scalar primitive —
/// including Phase 2j's `RecordPod` — triggers the trampoline path,
/// since compound records still cross memory scopes and cannot be
/// pass-through even when their layout is bytes-copyable.
fn sig_needs_trampoline(sig: &WitSig) -> bool {
    // Phase 2ℓ.9 — enums lower as a single flat i32 slot on both sides
    // of the boundary, indistinguishable from a Scalar u32 for
    // pass-through purposes. Treat them as scalar-pass-through here so
    // adding the dedicated `Enum` primitive doesn't force a fresh
    // trampoline on formerly-scalar boundaries.
    fn is_flat_passthrough(p: &WitPrimType) -> bool {
        matches!(p, WitPrimType::Scalar { .. } | WitPrimType::Enum { .. })
    }
    if sig.params.iter().any(|p| !is_flat_passthrough(p)) {
        return true;
    }
    if let Some(r) = &sig.result {
        if !is_flat_passthrough(r) {
            return true;
        }
    }
    false
}

fn maybe_wrap_cross_scope_func(expr: &str, current_scope: &[u32], wiring: &Wiring) -> String {
    let refs = extract_instance_indices(expr);
    if refs.is_empty() {
        return expr.to_string();
    }
    let global_to_scope: HashMap<u32, &Vec<u32>> = wiring
        .global_ci_idx
        .iter()
        .map(|((sp, _), g)| (*g, sp))
        .collect();
    let cross = refs.iter().any(|g| match global_to_scope.get(g) {
        Some(sp) => sp.as_slice() != current_scope,
        None => false,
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
///
/// # Phase C C8-emit-fixup — late-bound intrinsic-dispatch skip
///
/// One emit site — `emit_async_intrinsic_dispatch` at
/// `src/emit/transpile.rs:6635` — produces a closure whose body
/// reads `_lookupScheduler(_schedulers, _instances[G])` at CALL
/// time (after `instantiate()` has populated every instance slot).
/// Reporting `G` as a predecessor at closure-DEFINITION time
/// creates a spurious edge from the FromExports bag containing
/// the closure back to the primary core-instance the bag feeds
/// INTO, producing a 2-cycle that panics
/// `topological_reorder_emission` at
/// `src/emit/transpile.rs:3557-3563` with "cyclic dependency in
/// core-instance graph — placed 2 of 7 nodes". See
/// `docs/design-async-phase-c8-emit-fixup.md` §Q1.
///
/// The skip is a fixed-prefix lookback: any `_instances[N]` match
/// immediately preceded by the literal
/// `_lookupScheduler(_schedulers, ` is a late-bound intrinsic
/// dispatch and is NOT a real topological predecessor. The
/// prefix is unique to `emit_async_intrinsic_dispatch` and its
/// `#[cfg(test)]` shims; no other emitter in the codebase
/// generates it (audit: §Q2).
fn extract_instance_indices(js: &str) -> Vec<u32> {
    const PAT: &str = "_instances[";
    // Phase C C8-emit-fixup — fixed lookback prefix for the ONE
    // late-bound emit site. See doc comment above and §Q3.
    const LATE_BOUND_PREFIX: &str = "_lookupScheduler(_schedulers, ";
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
        // Phase C C8-emit-fixup — skip late-bound intrinsic dispatch.
        // Look back for the fixed prefix `_lookupScheduler(_schedulers, `
        // ending exactly at the start of `_instances[`. This is the
        // ONE lexical shape that produces a spurious dep (see §Q1).
        let match_start = cursor + off;
        if match_start >= LATE_BOUND_PREFIX.len() {
            let lookback = &js[match_start - LATE_BOUND_PREFIX.len()..match_start];
            if lookback == LATE_BOUND_PREFIX {
                // Advance past the closing `]` without reporting.
                if let Some(e) = rest.find(']') {
                    cursor = start + e + 1;
                } else {
                    break;
                }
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

/// Phase C C8-emit-fixup — expose `extract_instance_indices` for
/// Layer-1 shape tests without exposing the private function to
/// the public API surface. Mirrors the
/// `emit_async_intrinsic_dispatch_task_return_for_test` shim
/// pattern at `src/emit/transpile.rs:6328`.
#[cfg(test)]
pub(crate) fn extract_instance_indices_for_test(js: &str) -> Vec<u32> {
    extract_instance_indices(js)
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
    // Phase 2k — `--async-imports` (JSPI wrapping) is now supported for
    // transpile mode. The wrap discipline mirrors the js.rs
    // consumer/implementer emitters: each matched import is wrapped in
    // `new WebAssembly.Suspending(async ...)` and `emit_import_body` is
    // called with `jspi=true` so the JS impl call is awaited before the
    // return value is lowered. The corresponding wasm-side export must
    // be invoked through `WebAssembly.promising` to actually suspend
    // (canonical shape lives in `tests/jspi/run.mjs`).
    Ok(())
}

// ============================================================
//  Emitter halves
// ============================================================

fn emit_base64_decoder(out: &mut String) -> Result<()> {
    writeln!(
        out,
        "// Base64 → Uint8Array. Kept inline (no Node/browser assumption)."
    )?;
    writeln!(out, "function _b64ToU8(b64) {{")?;
    writeln!(out, "    if (typeof atob === \"function\") {{")?;
    writeln!(out, "        const bin = atob(b64);")?;
    writeln!(out, "        const out = new Uint8Array(bin.length);")?;
    writeln!(
        out,
        "        for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);"
    )?;
    writeln!(out, "        return out;")?;
    writeln!(out, "    }}")?;
    writeln!(
        out,
        "    // Node fallback: Buffer is a Uint8Array subclass."
    )?;
    writeln!(
        out,
        "    return new Uint8Array(Buffer.from(b64, \"base64\"));"
    )?;
    writeln!(out, "}}")?;
    writeln!(out)?;
    Ok(())
}

fn emit_module_byte_blobs(
    tree: &ComponentTree,
    async_fallback: AsyncFallback,
    pristine_by_slot: Option<&HashMap<(Vec<u32>, u32), Vec<u8>>>,
    out: &mut String,
) -> Result<()> {
    // Phase 2e: emit every core module across every scope. We key
    // them by a stable `<component_path>__<index>` slug so the
    // emit_transpile_instantiate side can reference them.
    //
    // Under `AsyncFallback::Dual` (PR 4) we emit TWO blobs per
    // module: `_module_bytes_<key>` from the pristine bytes preserved
    // in `pristine_by_slot`, and `_module_bytes_<key>_asyncify` from
    // the transformed bytes on `m.bytes`. Under `Asyncify`/`None`
    // (single blob) we emit only `_module_bytes_<key>` from
    // `m.bytes` — byte-identical to the pre-PR-4 shape so PR 3
    // snapshots keep passing verbatim.
    let dual = async_fallback.ships_both_module_variants();
    let mut modules: Vec<&crate::component::CoreModule> = tree.core_modules.iter().collect();
    modules.sort_by(|a, b| {
        a.component_path
            .cmp(&b.component_path)
            .then(a.index_in_component.cmp(&b.index_in_component))
    });
    for m in modules {
        // The primary/first blob: pristine under Dual, whatever's on
        // `m.bytes` otherwise.
        let primary_bytes: &[u8] = if dual {
            let key = (m.component_path.clone(), m.index_in_component);
            pristine_by_slot
                .and_then(|p| p.get(&key))
                .map(Vec::as_slice)
                .ok_or_else(|| {
                    anyhow!(
                        "transpile: Dual mode missing pristine bytes for scope {:?} slot {} \
                     (pristine_by_slot must be populated before Asyncify transform runs)",
                        m.component_path,
                        m.index_in_component
                    )
                })?
        } else {
            &m.bytes
        };
        let b64 = base64_encode(primary_bytes);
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

        if dual {
            // Second blob: the Asyncify-transformed variant, which by
            // now lives on `m.bytes` (Step 2's ordering: sidecar
            // snapshot runs BEFORE the transform pass).
            let b64_async = base64_encode(&m.bytes);
            writeln!(
                out,
                "const {} = _b64ToU8(",
                module_bytes_asyncify_ident(&m.component_path, m.index_in_component)
            )?;
            for chunk in b64_async.as_bytes().chunks(76) {
                let s = std::str::from_utf8(chunk).unwrap_or("");
                writeln!(out, "    \"{s}\" +")?;
            }
            writeln!(out, "    \"\"")?;
            writeln!(out, ");")?;
        }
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

/// PR 4 — companion to [`module_bytes_ident`] for the Asyncify-
/// transformed blob emitted under `--async-fallback=dual`. Same
/// root-vs-nested shape as the pristine ident, with a trailing
/// `_asyncify` suffix. The suffix is load-bearing: the compile-loop
/// picker (`_preferredBackend === "asyncify" ? <this> : <pristine>`)
/// and the shape-test regexes both pattern-match on it.
fn module_bytes_asyncify_ident(component_path: &[u32], idx: u32) -> String {
    format!("{}_asyncify", module_bytes_ident(component_path, idx))
}

fn emit_resource_tables_module_scope(ctx: &Ctx<'_>, out: &mut String) -> Result<()> {
    let imported_resources: Vec<_> = ctx.resources.iter().filter(|r| !r.exported).collect();
    if imported_resources.is_empty() {
        return Ok(());
    }
    writeln!(
        out,
        "// Per-imported-resource packed tables (Phase 2d primitive)."
    )?;
    writeln!(
        out,
        "// The flat `_ht_<slug>` companions are emitted by `emit_type_helpers`."
    )?;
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
    // Batch 67 (PR 4 Phase C) lifted the previous multi-instance
    // bail here. The per-instance `_drivers[i]` array + bind loop
    // now supports arbitrary `real_instance_count`. Multi-consumer
    // imports (one WIT import consumed by multiple core-instances)
    // are handled by batch 68 (Phase E) as a fail-loud bail with a
    // fixture-hint — currently 0 fixtures in the corpus exercise
    // that case per batch 64 sub-scout §3.
    //
    // Authoritative design:
    //   `docs/design-async-phase-b.md` §"Instance binding — driver
    //   map" `:662-777`, with the 2026-08-20 amendment at `:695-755`
    //   documenting PR 3.5a's single-`_driver` façade as the shape
    //   that landed pre-batch-67 and multi-instance as deferred.
    // Batch archaeology:
    //   * batch 63 — scout arc:
    //     `docs/design-async-phase-b-pr4-per-instance-driver-map-scout.md`
    //   * batch 64 — sub-scout locking D1–D5:
    //     `docs/design-async-phase-b-pr4-subscout-multi-consumer.md`
    //   * batch 65 — Phase A: `populate_wit_import_consumers` inverse
    //     map (this file, `:4125`).
    //   * batch 66 — Phase B+D: `SuspendSite::PerInstanceDriver`
    //     variant + wrap-site wiring (this file + `src/emit/js.rs`).
    //   * batch 67 (this batch) — Phase C: façade rewrite +
    //     `_drivers[i]` bind loop + D5 alias + bail lift.
    //
    // "Multi-instance" here means multiple REAL core-module
    // instantiations (`CoreInstanceWiring::Instantiate`); synthetic
    // `FromExports` bags are container objects without a
    // `WebAssembly.Instance` behind them, so they don't need their
    // own driver.

    writeln!(out, "export async function instantiate(imports = {{}}) {{")?;
    writeln!(out, "    let _memory, _realloc, _instance;")?;

    // Batch 67 (PR 4 Phase C) — per-core-instance driver map.
    // Replaces the single `_driver` façade from PR3.5a. Under
    // `--async-imports` we now emit ONE façade per real
    // `Instantiate` core-instance, indexed by the flat global
    // core-instance index that `_instances[<i>]` is keyed on.
    //
    // Wrap-site emit (see `resolve_wit_suspend_site`):
    //   * primary-consumer wrap sites emit `_driver.suspend(fn)`
    //     via the D5 alias (`const _driver = _drivers[<primary>];`)
    //     declared right after the per-instance bind loop below —
    //     byte-invariant with pre-batch-67 emit so the 24 downstream
    //     assertion pins in `tests/{asyncify,jspi,transpile}.rs`
    //     keep matching.
    //   * non-primary-consumer wrap sites emit
    //     `_drivers[<ci_idx>].suspend(fn)` directly (see
    //     `SuspendSite::PerInstanceDriver` in `src/emit/js.rs`).
    //
    // The façade objects below are late-bind on the Asyncify path
    // (arrow closures re-read `_drivers[<i>]` at call time, so the
    // post-instantiate replacement below is transparent) and
    // JSPI-eager on the JSPI path (return `new WebAssembly.Suspending(fn)`
    // synchronously because the imports table must be populated
    // BEFORE `WebAssembly.instantiate` sees it). See
    // `docs/design-async-phase-b.md` §"Instance binding — driver map"
    // `:662-777` (v1 sketch) + 2026-08-20 amendment `:695-755`
    // (façade + implDriver pattern that PR 3.5a landed and this
    // batch generalises across instances).
    let async_on = !ctx.options.async_imports.is_empty();
    // Detect the primary core instance early — batch 67 needs its
    // global index to (a) route primary-consumer wrap sites through
    // the `_driver` alias (byte-invariance, batch 64 D5), (b) name
    // the alias line at the tail of the bind loop, and (c) drive
    // the pre-existing primary memory/realloc pinning further down
    // (unchanged by this batch — same call, just hoisted).
    let (primary_global_idx, memory_export_name, realloc_export_name) =
        detect_primary(ctx, tree, wiring)?;
    // Enumerate every REAL Instantiate core-instance in stable
    // emission order. Synthetic `FromExports` bags have no wasm
    // exports to bind against and are skipped. The list feeds both
    // the pre-instantiate façade emit here AND the post-instantiate
    // bind loop below; computing once keeps the two passes aligned.
    let real_instantiates: Vec<u32> = {
        let mut v: Vec<u32> = Vec::new();
        for (scope_path, local_idx) in &wiring.emission_order {
            let scope = wiring.scope(scope_path)?;
            if let Some(CoreInstanceWiring::Instantiate { .. }) =
                scope.core_instances.get(*local_idx as usize)
            {
                v.push(wiring.global_ci(scope_path, *local_idx)?);
            }
        }
        v
    };
    if async_on {
        writeln!(out, "    const _drivers = [];")?;
        // `_implDriver` (singular) is the late-bind cell for the
        // PRIMARY instance's Asyncify path — byte-invariant with the
        // pre-batch-67 single-instance shape so the 24 downstream
        // test-assertion pins in `tests/{asyncify,jspi,transpile}.rs`
        // that reference `_implDriver` continue to match. Non-primary
        // real Instantiates get their late-bind cells under
        // `_implDrivers[<g>]` (declared only when a non-primary
        // instance actually exists, so single-instance fixtures like
        // `99-jspi-async-import` stay unchanged).
        writeln!(out, "    let _implDriver;")?;
        let has_non_primary = real_instantiates.iter().any(|&g| g != primary_global_idx);
        if has_non_primary {
            writeln!(out, "    const _implDrivers = [];")?;
        }
        for &g in &real_instantiates {
            // Per-instance façade — same late-bind + JSPI-eager
            // shape as the pre-batch-67 single `_driver` façade,
            // now keyed by global core-instance index. The primary's
            // façade closures reference `_implDriver` (byte-
            // invariant); non-primary façades reference
            // `_implDrivers[{g}]`.
            let (cell, cell_guard) = if g == primary_global_idx {
                ("_implDriver".to_string(), "_implDriver".to_string())
            } else {
                (format!("_implDrivers[{g}]"), format!("_implDrivers[{g}]"))
            };
            writeln!(out, "    _drivers[{g}] = {{")?;
            writeln!(out, "        suspend: (asyncFn) => {{")?;
            writeln!(
                out,
                "            if (_SUSPENSION_BACKENDS.jspi) return new WebAssembly.Suspending(asyncFn);"
            )?;
            writeln!(
                out,
                "            return function () {{ return {cell}.suspend(asyncFn).apply(null, arguments); }};"
            )?;
            writeln!(out, "        }},")?;
            writeln!(out, "        invoke: (exportFn) => {{")?;
            writeln!(
                out,
                "            if (_SUSPENSION_BACKENDS.jspi) return _SUSPENSION_BACKENDS.jspi.bindInstance(null).invoke(exportFn);"
            )?;
            // NOTE: `{cell}.invoke(exportFn, args)` is async and takes
            // `args` as its SECOND parameter (see `JS_ASYNCIFY_DRIVER`
            // in src/marshal.rs). Passing `arguments` as the second
            // argument matches; chaining `.apply(null, arguments)` off
            // the return value would call `.apply` on a Promise
            // (TypeError). Same discipline as PR3.5a Fix B.
            writeln!(
                out,
                "            return function () {{ return {cell}.invoke(exportFn, arguments); }};"
            )?;
            writeln!(out, "        }},")?;
            writeln!(
                out,
                "        abortAndReset: () => {{ if ({cell_guard}) {cell_guard}.abortAndReset(); }},"
            )?;
            writeln!(out, "    }};")?;
        }
        // Batch 64 D5 — backward-compat alias. Declared EARLY (before
        // wrap sites) so primary-consumer wrap-site emit through
        // `SuspendSite::LocalDriver` (`_driver.suspend(fn)`) sees the
        // façade at execution time. `_driver` captures the primary's
        // façade object; the façade's late-bind closures re-read
        // `_implDriver` at call time, so post-bind the 24 existing
        // test-assertion pins targeting `_driver.suspend(` /
        // `_driver.invoke(` continue to match byte-invariantly.
        writeln!(out, "    const _driver = _drivers[{primary_global_idx}];")?;
    }

    writeln!(out, "    const _wasmImports = {{}};")?;

    // Batch 66 (PR 4 Phase B+D) — build the batch-65 inverse map once.
    // Each of the 7 wrap sites in this function (and its
    // `emit_scoped_bag_wrapper` descendants) resolves the consuming
    // core-instance for its WIT surface via [`resolve_wit_suspend_site`]
    // and emits [`SuspendSite::PerInstanceDriver`] carrying the
    // consumer's global ci index. Batch 66 keeps the emit
    // byte-identical (the enum arm renders the same
    // `_driver.suspend(...)` text as [`SuspendSite::LocalDriver`]); the
    // consumer index is carried on the variant so batch 67 (Phase C)
    // can rewrite the arm to `_drivers[<ci_idx>].suspend(...)` alongside
    // the `_drivers` array + `const _driver = _drivers[<primary>];`
    // alias line without touching the wrap-site call graph again.
    let wit_import_consumers = populate_wit_import_consumers(wiring);

    // Batch 68 (PR 4 Phase E, per batch 64 sub-scout §D1 Option A) —
    // multi-consumer fail-loud bail. A single WIT import consumed by
    // more than one core-instance (i.e. `--async-imports`-matched
    // surface with `>1` distinct consuming (scope, local_ci) pairs)
    // cannot be served correctly by a single wrap site: PR 4's
    // per-instance `_drivers[<i>]` bind is per-instance, so a single
    // `_wasmImports[<ns>][<name>]` slot pointing at one
    // `_drivers[<i>].suspend(...)` closure is instance-detached for
    // every other consumer.
    //
    // Per batch 64 §3 audit both currently-shipping shape_* fixtures
    // (`inflect.adopt.wasm` and `wasi-nn-ort-smoke.adopt.hostboundary.wasm`)
    // — plus every other multi-instance component in the corpus —
    // exhibit ZERO multi-consumer wraps. This bail is therefore
    // observable-only under a future fixture; when one appears, the
    // maintainer picks between Option B (per-consumer wrapper
    // duplication) or Option C (Legacy `_suspend(...)` fallback).
    // Both are documented alternatives in the sub-scout §4.
    //
    // Only trip when `--async-imports` is enabled — the multi-consumer
    // hazard is JSPI-suspend-specific; sync bag wiring already
    // Just Works via `_wasmImports[<ns>][<name>]` sharing.
    if !ctx.options.async_imports.is_empty() {
        for ((namespace, name), consumers) in &wit_import_consumers {
            if consumers.len() > 1 && ctx.options.async_imports.matches(namespace, name) {
                bail!(
                    "transpile: multi-consumer WIT import `{}#{}` (consumed by {} core-instances) \
                     with `--async-imports` enabled is not supported. Per-consumer wrapper \
                     duplication (Option B) or Legacy `_suspend(...)` fallback (Option C) is \
                     required — batch 64 sub-scout §4 documents the maintainer decision. See \
                     docs/design-async-phase-b-pr4-subscout-multi-consumer.md.",
                    namespace,
                    name,
                    consumers.len()
                );
            }
        }
    }

    // Host-facing trampoline bag. In Phase 2e the top-level WIT
    // surface is still the only host boundary — every nested-component
    // import is either (a) wired to a top-level import via
    // component-instantiate args, or (b) canon-lowered from a
    // top-level component-func. Either way the host-facing bag lives
    // at `_wasmImports` (single, flat).
    writeln!(out, "    _wasmImports[\"$root\"] = {{}};")?;
    for (name, f) in &ctx.import_funcs {
        let src_lookup = format!("imports[{}]", js_string(name));
        let jspi = ctx.options.async_imports.matches("$root", name);
        let prefix = if f.kind.is_async() || jspi {
            "async "
        } else {
            ""
        };
        // Batch 66 — resolve via the batch-65 inverse map. Byte-
        // identical to `SuspendSite::LocalDriver` for now (same emit
        // text); the resolved `ci_idx` gets consumed by batch 67.
        let site = resolve_wit_suspend_site(
            wiring,
            &wit_import_consumers,
            primary_global_idx,
            "$root",
            name,
        );
        let (open, close) = suspending_wrap(jspi, site);
        writeln!(
            out,
            "    _wasmImports[\"$root\"][{}] = {open}{prefix}(...args) => {{",
            js_string(name)
        )?;
        emit_import_body(ctx, name, &src_lookup, f, "        ", jspi, out)?;
        writeln!(out, "    }}{close};")?;
    }
    for g in &ctx.import_ifaces {
        writeln!(out, "    _wasmImports[{}] = {{}};", js_string(&g.ns))?;
        for (fname, f) in &g.funcs {
            let src_lookup = format!(
                "(imports[{}] ?? {{}})[{}]",
                js_string(&g.ns),
                js_string(fname)
            );
            let jspi = ctx.options.async_imports.matches(&g.ns, fname);
            let prefix = if f.kind.is_async() || jspi {
                "async "
            } else {
                ""
            };
            // Batch 66 — same batch-65-map lookup as the $root
            // freestanding-import wrap site above.
            let site = resolve_wit_suspend_site(
                wiring,
                &wit_import_consumers,
                primary_global_idx,
                &g.ns,
                fname,
            );
            let (open, close) = suspending_wrap(jspi, site);
            writeln!(
                out,
                "    _wasmImports[{}][{}] = {open}{prefix}(...args) => {{",
                js_string(&g.ns),
                js_string(fname)
            )?;
            let ctx_name = format!("{}.{fname}", g.ns);
            emit_import_body(ctx, &ctx_name, &src_lookup, f, "        ", jspi, out)?;
            writeln!(out, "    }}{close};")?;
        }
        for rid in &g.resources {
            if let Some(r) = ctx.resource_for(*rid) {
                if !r.exported {
                    // Batch 66 — resource-level probe. `emit_imported_
                    // resource_binds` emits several `suspending_wrap`
                    // calls internally (constructor + methods +
                    // statics), all sharing the passed-in `site`. The
                    // probe picks a representative WIT surface for the
                    // resource (constructor if present, else first
                    // method, else first static) and resolves via the
                    // batch-65 map. Byte-identical to
                    // `SuspendSite::LocalDriver` for now regardless of
                    // which representative wins; batch 67 (Phase C)
                    // will thread a per-op resolver into
                    // `emit_imported_resource_binds` if per-op
                    // divergence turns out to matter for real fixtures.
                    let site = resolve_resource_suspend_site(
                        wiring,
                        &wit_import_consumers,
                        primary_global_idx,
                        &g.ns,
                        r,
                    );
                    emit_imported_resource_binds(ctx, r, "imports", site, out)?;
                }
            }
        }
    }

    writeln!(out)?;
    writeln!(
        out,
        "    // Compile every core module (all base64-embedded above)."
    )?;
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
    let dual_blobs = ctx.options.async_fallback.ships_both_module_variants();
    for m in &all_modules {
        let key = module_map_key(&m.component_path, m.index_in_component);
        let pristine_ident = module_bytes_ident(&m.component_path, m.index_in_component);
        if dual_blobs {
            // PR 4 — pick the pristine blob under JSPI, the
            // Asyncify-transformed one otherwise. `_preferredBackend`
            // was assigned at module load by `_selectBlob()` inlined
            // above (JS_PREFERRED_BLOB_PICKER). The ternary body is
            // load-bearing text for `dual_mode_compile_loop_switches_on_preferred_backend`.
            let asyncify_ident =
                module_bytes_asyncify_ident(&m.component_path, m.index_in_component);
            writeln!(
                out,
                "    _mods.set({key}, await WebAssembly.compile(\
                 _preferredBackend === \"asyncify\" ? {asyncify_ident} : {pristine_ident}));",
                key = js_string(&key),
            )?;
        } else {
            writeln!(
                out,
                "    _mods.set({}, await WebAssembly.compile({}));",
                js_string(&key),
                pristine_ident
            )?;
        }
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

    // Phase 2h — detect the per-scope primary (memory + realloc source)
    // before emitting core-instances. Trampoline emission in
    // `emit_one_core_instance`'s FromExports path consumes this map to
    // decide whether a boundary needs a full lift+lower or can degrade
    // to Phase 2g's scalar shim.
    let scope_primaries = detect_scope_primaries(wiring)?;

    // Emit each core-instance in emission order.
    for (scope_path, local_idx) in &wiring.emission_order {
        let scope = wiring.scope(scope_path)?;
        let ci = &scope.core_instances[*local_idx as usize];
        let global = wiring.global_ci(scope_path, *local_idx)?;
        emit_one_core_instance(
            ctx,
            tree,
            wiring,
            &scope_primaries,
            &wit_import_consumers,
            primary_global_idx,
            scope_path,
            global,
            ci,
            out,
        )?;
    }

    // Emit the per-scope memory+realloc registry AFTER all instances
    // are constructed. Trampolines from-exports bags reference this
    // registry lazily (inside their own IIFE bodies), so the assignments
    // must complete before any bag containing a trampoline is used.
    emit_scope_primary_registry(&scope_primaries, out)?;

    // Primary core instance (backs the top-level exports) — hoisted
    // above to the head of `emit_transpile_instantiate` so batch 67
    // (PR 4 Phase C) can consult `primary_global_idx` when picking
    // between `SuspendSite::LocalDriver` (primary consumer, alias
    // through `_driver`) and `SuspendSite::PerInstanceDriver`
    // (non-primary consumer, `_drivers[<ci_idx>]`) at wrap-site emit.
    // The `memory_export_name` / `realloc_export_name` locals are
    // shadowed here from the hoisted `let`.
    let _ = (
        primary_global_idx,
        &memory_export_name,
        &realloc_export_name,
    );

    writeln!(out)?;
    writeln!(
        out,
        "    // Primary core instance (supplies _memory + _realloc)."
    )?;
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
        writeln!(out, "    _memory = _instance.exports.memory;")?;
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

    // Phase C C6a — per-instance scheduler map. One `Scheduler` per
    // scope primary (memory/realloc sourced from the per-scope
    // `_scopeMem` / `_scopeRealloc` registry emitted above by
    // `emit_scope_primary_registry`); secondary instances within a
    // scope fold into their primary's scheduler at C6a. The ambient
    // `_scheduler` local aliases the primary instance's scheduler so
    // every existing wrapper text below reads `_scheduler.X()`
    // byte-identically for the single-instance shape (Option B). See
    // docs/design-async-phase-c6a-scheduler-map.md §Step 4.
    if ctx.async_surface_seen {
        writeln!(out)?;
        writeln!(
            out,
            "    // Phase C C6a — per-instance scheduler map. One \
             `Scheduler` per non-null core-instance; memory/realloc \
             sourced from the per-scope primary registry emitted \
             above."
        )?;
        writeln!(out, "    const _schedulers = new Map();")?;
        let mut keys: Vec<&Vec<u32>> = scope_primaries.keys().collect();
        keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        for scope_path in keys {
            let prim = &scope_primaries[scope_path];
            let key = scope_key_str(scope_path);
            writeln!(
                out,
                "    _schedulers.set(_instances[{g}], _makeScheduler(_instances[{g}], {{ memory: _scopeMem[{k}], realloc: _scopeRealloc[{k}] }}));",
                g = prim.global_ci,
                k = js_string(&key)
            )?;
            // Phase C C8-runtime-fixup-8 — Touch-point C-follow. Alias
            // every SIBLING core-instance in this scope to the same
            // scheduler so `_bridgeEndpoint`'s
            // `srcSchedulers.get(srcInstance)` initial lookup succeeds
            // for any instance in the scope (not just the scope primary).
            // Fixes a latent handle-collision defect surfaced during
            // fixup-8 round-trip: the fallback scan in `_bridgeEndpoint`
            // matches by handle number alone, so when two schedulers
            // both hold handle 1, the scan picks the wrong pair.
            // Registering sibling aliases makes the initial `get()` hit
            // the correct scheduler by identity, bypassing the fallback.
            if let Ok(scope) = wiring.scope(scope_path) {
                for local_idx in 0..scope.core_instances.len() {
                    let local_u32 = local_idx as u32;
                    if let Ok(sib_g) = wiring.global_ci(scope_path, local_u32) {
                        if sib_g == prim.global_ci {
                            continue;
                        }
                        writeln!(
                            out,
                            "    _schedulers.set(_instances[{sib_g}], _schedulers.get(_instances[{prim_g}]));",
                            prim_g = prim.global_ci
                        )?;
                    }
                }
            }
        }
        // Primary alias — every top-level wrapper text in
        // emit_transpile_instantiate below reads `_scheduler.X()`
        // (unchanged from C5a/C5b); resolve the ambient alias to the
        // primary instance's scheduler so wrapper text stays byte-
        // identical for the single-instance shape (all current
        // transpile fixtures on main).
        writeln!(
            out,
            "    const _scheduler = _schedulers.get(_instances[{primary_global_idx}]);"
        )?;
        // Phase C C8-runtime-fixup-8 — Touch-point C. Register this
        // instantiation's scheduler map with the module-scope
        // `_liveSchedulerMaps` registry so `_liftFuture`'s bridged-
        // endpoint fallback at src/marshal.rs:136 can locate
        // `_waitables` entries whose handles are passed through
        // `taskReturn` at fixup-7's OUTER trampoline dispatch. Gated on
        // `ctx.async_surface_seen` via the surrounding `if` block —
        // sync-only fixtures emit no _schedulers map and thus no
        // registration.
        writeln!(out, "    _registerSchedulers(_schedulers);")?;
    }

    // Batch 67 (PR 4 Phase C) — per-instance driver bind. Iterates
    // over every real `Instantiate` core-instance (skipping synthetic
    // `FromExports` bags) and populates the per-instance late-bind
    // cell with the `bindInstance(...)` result. The primary's cell
    // is the singular `_implDriver` (byte-invariant with pre-batch-67
    // single-instance emit); non-primary instances land in
    // `_implDrivers[<g>]`. The corresponding `_drivers[<g>]` façade
    // emitted at the top of `instantiate()` reads through the cell
    // at call time, so post-bind the wrap-site closures cached in
    // `_wasmImports` transparently pick up the real driver.
    //
    // Per-instance memory / realloc naming uses the runtime
    // convention probe (batch 64 D3/D4 fallback discipline): each
    // real Instantiate typically exports `memory` +
    // `cabi_realloc`/`realloc`; the emit-time `ScopeWiring::
    // core_memory_provenance` / `CoreFuncProv::Alias` layer only
    // covers scopes whose canon-lift declared a memory option, so
    // unmatched instances fall back to the naming convention. The
    // Asyncify `bindInstance` throws a clear per-instance error
    // when either export is missing.
    //
    // - JSPI hosts: the late-bind cell is informational — the
    //   façade's `.suspend(fn)` returns `WebAssembly.Suspending(fn)`
    //   directly and `abortAndReset()` late-bind guards `if (cell)`.
    // - Asyncify hosts: `_SUSPENSION_BACKENDS.asyncify.bindInstance`
    //   reads the memory + realloc + `asyncify_*` exports and
    //   returns a `{ suspend, invoke, abortAndReset }` driver.
    // - Neither (backend === "none"): fall back to the module-scope
    //   `_suspend`/`_invoke` primitives so the load-clean, throw-
    //   at-first-suspending-call lazy-error contract holds on hosts
    //   without any suspension support.
    if async_on {
        for &g in &real_instantiates {
            let cell = if g == primary_global_idx {
                "_implDriver".to_string()
            } else {
                format!("_implDrivers[{g}]")
            };
            writeln!(out, "    {{")?;
            writeln!(
                out,
                "        const _inst_{g} = {{ exports: _instances[{g}] }};"
            )?;
            writeln!(
                out,
                "        const _backend_{g} = _selectSuspensionBackend(_inst_{g});"
            )?;
            writeln!(
                out,
                "        const _memoryName_{g} = _inst_{g}.exports.memory ? \"memory\" : null;"
            )?;
            writeln!(
                out,
                "        const _reallocName_{g} = _inst_{g}.exports.cabi_realloc ? \"cabi_realloc\" : (_inst_{g}.exports.realloc ? \"realloc\" : null);"
            )?;
            writeln!(
                out,
                "        {cell} = (_backend_{g} !== \"none\" && _SUSPENSION_BACKENDS[_backend_{g}])"
            )?;
            writeln!(
                out,
                "            ? _SUSPENSION_BACKENDS[_backend_{g}].bindInstance(_inst_{g}, _memoryName_{g}, _reallocName_{g}, 16384)"
            )?;
            writeln!(
                out,
                "            : {{ suspend: _suspend, invoke: _invoke, abortAndReset: () => {{}} }};"
            )?;
            writeln!(out, "    }}")?;
        }
    }

    // Phase 2h — emit the `_scopeMem["root"]` fallback alias so
    // top-level export trampolines (below) can source from root scope
    // even when root has no canon-lift declaring memory.
    emit_root_scope_alias(out)?;

    // Gap C — deferred start-function invocations. Fires reactor
    // `_initialize` / command `_start` core exports and any
    // wasm-component-ld start-shim's arg-resolved target function
    // AFTER every core-instance has been materialised and every
    // JSPI import trampoline is wired to `_wasmImports`. Under
    // `--async-imports` each invocation is wrapped in
    // `WebAssembly.promising(...)` so a JSPI-suspending import the
    // initializer transitively reaches has a Promising frame to
    // yield through. See `detect_deferred_starts` for how the list
    // is populated.
    emit_deferred_starts(ctx, wiring, out)?;

    // Phase 2g/2h — populate `_instance.exports[<core_name>]` for every
    // WIT-declared top-level export. The single-module lane assumes
    // one primary instance exports every top-level name; real adopts
    // route each export through a distinct core-instance via
    // canon-lift chains. We resolve each name via the wiring and
    // assign the resulting expression so `emit_export_body`'s
    // `_instance.exports[core_name]` reference resolves correctly.
    //
    // Phase 2h upgrade: when the resolved destination is in a
    // DIFFERENT scope than root AND the WIT function is non-scalar,
    // wrap the destination reference in a cross-scope trampoline
    // rooted at `_scopeMem["root"]` (= `_memory`). Otherwise fall back
    // to Phase 2g's permissive shim (scalar signatures + same-scope
    // destinations).
    for (name, f) in &ctx.export_funcs {
        if let Some(expr) = resolve_top_level_freestanding_export(ctx, tree, wiring, name)? {
            let wrapped =
                maybe_wrap_top_level_export(ctx, wiring, &scope_primaries, name, f, &expr);
            writeln!(
                out,
                "    _instance.exports[{key}] = {wrapped};",
                key = js_string(name),
            )?;
        }
    }
    for g in &ctx.export_ifaces {
        for (fname, f) in &g.funcs {
            let core_name = format!("{}#{}", g.ns, fname);
            if let Some(expr) = resolve_top_level_interface_export(ctx, tree, wiring, &g.ns, fname)?
            {
                let wrapped = maybe_wrap_top_level_export(
                    ctx,
                    wiring,
                    &scope_primaries,
                    &core_name,
                    f,
                    &expr,
                );
                writeln!(
                    out,
                    "    _instance.exports[{key}] = {wrapped};",
                    key = js_string(&core_name),
                )?;
            }
        }
    }

    // Exports.
    writeln!(out, "    const _exports = {{}};")?;
    // Task #16 (Phase B export auto-wrap, option (a)): mirror the
    // Consumer emit's `_driver.invoke(...)` wrap so callers can
    // `await exports.<name>(...)` on both JSPI and Asyncify hosts
    // without threading through `exports._driver.invoke(raw)` by hand.
    // The classifier collapses to the pre-Task-#16 shape under
    // `AsyncFallback::None` so JSPI-only fixtures remain
    // byte-identical (see
    // docs/design-async-phase-b-export-autowrap.md §Snapshot churn).
    // Transpile currently binds a single module-scope `_driver`
    // (single-core-instance snapshots); the design's `_drivers[<i>]`
    // per-owning-instance name is a future extension when multi-core
    // wire-up lands.
    let auto_wrap = ctx.options.should_auto_wrap_exports();
    for (name, f) in &ctx.export_funcs {
        if auto_wrap {
            // Task #16 fix — see js.rs::emit_instantiate comment. The
            // raw wasm export must be handed to `_driver.invoke` so
            // JSPI's `WebAssembly.promising` accepts it; wrapping a JS
            // closure trips promising's shape check and returns the
            // closure unwrapped, and the bare closure then calls the
            // suspending wasm export outside any promising frame.
            let sanitized = super::sanitize_slug_local(name);
            let wrap = format!("_p_{sanitized}");
            writeln!(
                out,
                "    const {wrap} = _driver.invoke(_instance.exports[{}]);",
                js_string(name)
            )?;
            writeln!(
                out,
                "    _exports[{}] = async (...args) => {{",
                js_string(name)
            )?;
            emit_export_body_wrapped(ctx, name, f, "        ", out, Some(&wrap))?;
            writeln!(out, "    }};")?;
        } else {
            let prefix = if f.kind.is_async() { "async " } else { "" };
            writeln!(
                out,
                "    _exports[{}] = {prefix}(...args) => {{",
                js_string(name)
            )?;
            emit_export_body(ctx, name, f, "        ", out)?;
            writeln!(out, "    }};")?;
        }
    }
    for g in &ctx.export_ifaces {
        writeln!(out, "    _exports[{}] = {{}};", js_string(&g.ns))?;
        for (fname, f) in &g.funcs {
            let core_name = format!("{}#{}", g.ns, fname);
            if auto_wrap {
                let sanitized = super::sanitize_slug_local(&core_name);
                let wrap = format!("_p_{sanitized}");
                writeln!(
                    out,
                    "    const {wrap} = _driver.invoke(_instance.exports[{}]);",
                    js_string(&core_name)
                )?;
                writeln!(
                    out,
                    "    _exports[{}][{}] = async (...args) => {{",
                    js_string(&g.ns),
                    js_string(fname)
                )?;
                emit_export_body_wrapped(ctx, &core_name, f, "        ", out, Some(&wrap))?;
                writeln!(out, "    }};")?;
            } else {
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
    }
    writeln!(
        out,
        "    Object.defineProperty(_exports, \"_instance\", {{ value: _instance, enumerable: false }});"
    )?;
    writeln!(
        out,
        "    Object.defineProperty(_exports, \"_instances\", {{ value: _instances, enumerable: false }});"
    )?;
    // PR3.5a Open Q #1 — expose the per-instance driver so test
    // harnesses and advanced callers can inspect / drive it directly
    // (matches Consumer emit at `emit::js::emit_instantiate`). Non-
    // enumerable, same discipline as `_instance` / `_instances`.
    // Emitted only when `--async-imports` was non-empty (else `_driver`
    // was never declared).
    if !ctx.options.async_imports.is_empty() {
        writeln!(
            out,
            "    Object.defineProperty(_exports, \"_driver\", {{ value: _driver, enumerable: false }});"
        )?;
    }

    // PR 4 — expose the chosen suspension backend as a non-enumerable
    // `_activeSuspensionBackend` seam so introspection drivers
    // (tests/asyncify/run.mjs, tests/asyncify/dual-probe.mjs) can
    // observe whether the module picked JSPI or Asyncify without
    // instantiating anything else. Under Dual, reflect
    // `_preferredBackend` (the pre-compile pick). Under Asyncify /
    // async-imports-with-no-fallback (single blob), reflect the
    // post-instantiate `_selectSuspensionBackend(_instance)` answer.
    // Under None (no --async-imports at all), skip the emit — no
    // suspension registry is inlined, no backend to report.
    if !ctx.options.async_imports.is_empty() {
        let value_expr = if ctx.options.async_fallback.ships_both_module_variants() {
            "_preferredBackend".to_string()
        } else {
            "_selectSuspensionBackend(_instance)".to_string()
        };
        writeln!(
            out,
            "    Object.defineProperty(_exports, \"_activeSuspensionBackend\", {{ value: {value_expr}, enumerable: false }});"
        )?;
    }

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
            // Phase C C8-runtime-fixup-11 — insert<T> must populate BOTH
            // the JS-instance table `_ht_<slug>` (consumed by
            // `_lift_<slug>` and the canonical `[resource-drop]<T>`
            // accessor) AND the cross-scope-registered resource table
            // `_rt_<slug>` (consumed by the bridge pump's
            // `_translateHandle`). Both tables start with slot 0 reserved
            // so the first insertion returns handle 1 in each, and under
            // the shared-scope wac-plug pattern allocation is single-
            // threaded per instantiate — the two handles ALWAYS match.
            // A defense-in-depth throw fires if they diverge (e.g. a
            // future subsystem freeing from one table but not the
            // other). Q2 conditional gate: this transpile-emit path
            // always emits `_rt_<slug>` for imported resources via
            // `emit_resource_tables_module_scope`, so the `_rt_` symbol
            // is guaranteed in scope. See
            // docs/design-async-phase-c8-runtime-fixup-11.md §5
            // Touch-point A + §10 Q1/Q2.
            writeln!(out, "            insert{}(inst) {{", r.ts_class)?;
            writeln!(
                out,
                "                const _hh = _ht_{}.insert(inst);",
                r.slug
            )?;
            writeln!(
                out,
                "                const _rh = _rscTableCreateOwn(_rt_{}, _hh);",
                r.slug
            )?;
            writeln!(
                out,
                "                if (_hh !== _rh) throw new Error(\"_hostResources.insert{}: table drift — _ht_=\" + _hh + \" _rt_=\" + _rh);",
                r.ts_class
            )?;
            writeln!(out, "                return _hh;")?;
            writeln!(out, "            }},")?;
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

/// Phase 2ℓ.10 — parse a resolved value expression of the form
/// `_wasmImports["ns"]["name"]` back to `(ns, name)`. Returns None
/// for any other shape.
///
/// Emitter-side pairing to [`emit::js`]'s `_wasmImports[<ns>][<name>]`
/// emissions: we control both sides of the string, so a byte-exact
/// parser is sufficient (no whitespace / no arithmetic).
fn parse_wasm_imports_ref(expr: &str) -> Option<(String, String)> {
    let s = expr.strip_prefix("_wasmImports[")?;
    let (ns, rest) = parse_js_string_literal(s)?;
    let s = rest.strip_prefix("][")?;
    let (name, rest) = parse_js_string_literal(s)?;
    if rest != "]" {
        return None;
    }
    Some((ns, name))
}

/// Pull a JS-string literal off the front of `s`, matching what
/// [`emit::js::js_string`] emits: `"..."` with `\\`, `\"`, `\n`, `\r`
/// escapes. Returns (unescaped_content, remainder_after_closing_quote).
fn parse_js_string_literal(s: &str) -> Option<(String, &str)> {
    let s = s.strip_prefix('"')?;
    let bytes = s.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\\' {
            let n = *bytes.get(i + 1)?;
            let ch = match n {
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                b'\\' => '\\',
                b'"' => '"',
                _ => n as char,
            };
            out.push(ch);
            i += 2;
            continue;
        }
        if c == b'"' {
            return Some((out, &s[i + 1..]));
        }
        // Multi-byte UTF-8 handled by copying the rest via char walk.
        let ch = s[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    None
}

/// Kind of the imported wrapper referenced by a `_wasmImports[ns][name]`
/// pattern — enough for the bag-install site to emit a scope-aware
/// closure over the caller-scope's memory + realloc.
enum ImportRefKind<'a> {
    /// Freestanding function on `$root` or a WIT interface.
    Func(&'a Function),
    /// Imported resource constructor: `[constructor]<name>`.
    ResourceCtor(&'a crate::emit::ResourceInfo<'a>),
    /// Imported resource instance method: `[method]<class>.<short>`.
    ResourceMethod(&'a crate::emit::ResourceInfo<'a>, &'a Function),
    /// Imported resource static: `[static]<class>.<short>`.
    ResourceStatic(&'a crate::emit::ResourceInfo<'a>, &'a Function),
    /// Imported resource dtor: `[resource-drop]<name>`. No memory
    /// crossing — the bag can install the root wrapper reference as-is.
    ResourceDrop(&'a crate::emit::ResourceInfo<'a>),
}

/// Resolve a `_wasmImports[ns][name]` pattern to what kind of WIT-level
/// import it refers to. Returns None for a synthesized name that
/// doesn't match anything in `ctx` (e.g., `--auto-alias-wasi` alias).
fn resolve_import_ref<'a>(ctx: &'a Ctx<'_>, ns: &str, name: &str) -> Option<ImportRefKind<'a>> {
    // Freestanding func: $root world imports, or a member of an
    // interface group.
    if ns == "$root" {
        if let Some((_, f)) = ctx.import_funcs.iter().find(|(n, _)| n == name) {
            return Some(ImportRefKind::Func(*f));
        }
    } else {
        for g in &ctx.import_ifaces {
            if g.ns != ns {
                continue;
            }
            if let Some((_, f)) = g.funcs.iter().find(|(n, _)| n == name) {
                return Some(ImportRefKind::Func(*f));
            }
        }
    }
    // Resource op: [constructor]X, [method]X.Y, [static]X.Y,
    // [resource-drop]X. Match against every imported resource whose
    // owner ns is `ns`.
    if let Some(rest) = name.strip_prefix("[constructor]") {
        for r in &ctx.resources {
            if !r.exported && r.owner_ns.as_deref() == Some(ns) && r.wit_name == rest {
                return Some(ImportRefKind::ResourceCtor(r));
            }
        }
    } else if let Some(rest) = name.strip_prefix("[method]") {
        let (class, short) = rest.split_once('.')?;
        for r in &ctx.resources {
            if !r.exported && r.owner_ns.as_deref() == Some(ns) && r.wit_name == class {
                let m = r.methods.iter().find(|m| {
                    let s = m
                        .name
                        .rsplit_once('.')
                        .map(|(_, s)| s)
                        .unwrap_or(m.name.as_str());
                    s == short
                })?;
                return Some(ImportRefKind::ResourceMethod(r, *m));
            }
        }
    } else if let Some(rest) = name.strip_prefix("[static]") {
        let (class, short) = rest.split_once('.')?;
        for r in &ctx.resources {
            if !r.exported && r.owner_ns.as_deref() == Some(ns) && r.wit_name == class {
                let s = r.statics.iter().find(|s| {
                    let short_name = s
                        .name
                        .rsplit_once('.')
                        .map(|(_, s)| s)
                        .unwrap_or(s.name.as_str());
                    short_name == short
                })?;
                return Some(ImportRefKind::ResourceStatic(r, *s));
            }
        }
    } else if let Some(rest) = name.strip_prefix("[resource-drop]") {
        for r in &ctx.resources {
            if !r.exported && r.owner_ns.as_deref() == Some(ns) && r.wit_name == rest {
                return Some(ImportRefKind::ResourceDrop(r));
            }
        }
    }
    None
}

/// Phase 2ℓ.10 — emit `_bag[<slot>] = <scope-bound wrapper>;` for a
/// value expression that resolved to `_wasmImports[<ns>][<name>]`.
/// Binds the caller-scope's memory + realloc into the wrapper body so
/// every lift/lower reads and writes the CALLER's linear memory, not
/// root's.
///
/// Returns Ok(true) if a scoped wrapper was emitted; Ok(false) if the
/// (ns, name) doesn't correspond to any known WIT-level import (caller
/// should fall back to the raw reference).
///
/// The V5 root cause (see Phase 2ℓ.9 §5): the pre-Phase 2ℓ.10 emitter
/// installs `_wasmImports[ns][name]` byte-for-byte into every non-root
/// bag. That wrapper's body reads `_memory` / `_realloc` — which are
/// root's memory + realloc — no matter which scope's guest actually
/// calls the wrapper. When a shim in scope c1_0_4 calls the wrapper
/// with a pointer into ITS memory, the wrapper writes into c0's memory
/// at that address; the shim reads back zeros. This helper closes the
/// gap by emitting a per-install wrapper body that resolves `_scopeMem[
/// scope_key]` / `_scopeRealloc[scope_key]` at call time (both maps are
/// object references populated in `emit_scope_primary_registry`; even
/// though the map entries are populated after the bag is built, the
/// closure captures the map ITSELF and dereferences at call time, so
/// no ordering hazard).
fn emit_scoped_bag_wrapper(
    ctx: &Ctx<'_>,
    // Batch 66 (PR 4 Phase B+D) — batch-65 inverse map for the 4
    // internal wrap sites (Func / ResourceCtor / ResourceMethod /
    // ResourceStatic). Batch 67 (PR 4 Phase C) — the resolver now
    // returns `SuspendSite::PerInstanceDriver { ci_idx }` for
    // non-primary consumers (emits `_drivers[<ci_idx>].suspend(...)`)
    // and `SuspendSite::LocalDriver` for primary consumers (emits
    // `_driver.suspend(...)` via the D5 alias, byte-invariant).
    wiring: &Wiring,
    wit_import_consumers: &BTreeMap<(String, String), BTreeSet<(Vec<u32>, u32)>>,
    primary_global_idx: u32,
    scope_path: &[u32],
    bag_slot: &str,
    ns: &str,
    name: &str,
    indent: &str,
    out: &mut String,
) -> Result<bool> {
    let kind = match resolve_import_ref(ctx, ns, name) {
        Some(k) => k,
        None => return Ok(false),
    };
    let scope_key = scope_key_str(scope_path);
    let mem_expr = format!("_scopeMem[{}]", js_string(&scope_key));
    let rlc_expr = format!("_scopeRealloc[{}]", js_string(&scope_key));
    let inner_indent = format!("{indent}    ");
    let ns_key = js_string(ns);
    let slot_key = js_string(bag_slot);
    match kind {
        ImportRefKind::Func(f) => {
            let jspi = ctx.options.async_imports.matches(ns, name);
            let prefix = if f.kind.is_async() || jspi {
                "async "
            } else {
                ""
            };
            // Batch 66 (PR 4 Phase B+D) — resolve via the batch-65
            // inverse map. Unreachable under the current single-
            // instance-only fixture corpus (the multi-instance bail at
            // `emit_transpile_instantiate` still fires), so the
            // resolution is exercised only once Phase C lifts the bail;
            // byte-identity holds regardless (both `LocalDriver` and
            // `PerInstanceDriver` render `_driver.suspend(...)` in
            // batch 66).
            let site = resolve_wit_suspend_site(
                wiring,
                wit_import_consumers,
                primary_global_idx,
                ns,
                name,
            );
            let (open, close) = suspending_wrap(jspi, site);
            let src_lookup = if ns == "$root" {
                format!("imports[{}]", js_string(name))
            } else {
                format!("(imports[{ns_key}] ?? {{}})[{}]", js_string(name))
            };
            let ctx_name = if ns == "$root" {
                name.to_string()
            } else {
                format!("{ns}.{name}")
            };
            writeln!(
                out,
                "{indent}_bag[{slot_key}] = {open}{prefix}(...args) => {{"
            )?;
            emit_import_body_mem(
                ctx,
                &ctx_name,
                &src_lookup,
                f,
                &inner_indent,
                jspi,
                &mem_expr,
                &rlc_expr,
                out,
            )?;
            writeln!(out, "{indent}}}{close};")?;
        }
        ImportRefKind::ResourceCtor(r) => {
            let jspi = ctx.options.async_imports.matches(ns, name);
            // Batch 66 — same batch-65-map lookup as the Func arm.
            // `name` is already the canonical `[constructor]<wit_name>`
            // core-name (see `resolve_import_ref`), so it lines up
            // directly with the batch-65 map's `(ns, fn_name)` key.
            let site = resolve_wit_suspend_site(
                wiring,
                wit_import_consumers,
                primary_global_idx,
                ns,
                name,
            );
            let (open, close) = suspending_wrap(jspi, site);
            let prefix = if jspi { "async " } else { "" };
            writeln!(
                out,
                "{indent}_bag[{slot_key}] = {open}{prefix}(...args) => {{"
            )?;
            emit_scoped_ctor_body(ctx, r, ns, &inner_indent, jspi, &mem_expr, &rlc_expr, out)?;
            writeln!(out, "{indent}}}{close};")?;
        }
        ImportRefKind::ResourceMethod(r, m) => {
            let jspi = ctx.options.async_imports.matches(ns, name);
            // Batch 66 — same batch-65-map lookup as the Func arm.
            // `name` is `[method]<wit_name>.<short>` and matches the
            // batch-65 map's key directly.
            let site = resolve_wit_suspend_site(
                wiring,
                wit_import_consumers,
                primary_global_idx,
                ns,
                name,
            );
            let (open, close) = suspending_wrap(jspi, site);
            let prefix = if jspi { "async " } else { "" };
            writeln!(
                out,
                "{indent}_bag[{slot_key}] = {open}{prefix}(...args) => {{"
            )?;
            emit_scoped_method_body(
                ctx,
                r,
                m,
                ns,
                &inner_indent,
                false,
                jspi,
                &mem_expr,
                &rlc_expr,
                out,
            )?;
            writeln!(out, "{indent}}}{close};")?;
        }
        ImportRefKind::ResourceStatic(r, s) => {
            let jspi = ctx.options.async_imports.matches(ns, name);
            // Batch 66 — same batch-65-map lookup as the Func arm.
            // `name` is `[static]<wit_name>.<short>`.
            let site = resolve_wit_suspend_site(
                wiring,
                wit_import_consumers,
                primary_global_idx,
                ns,
                name,
            );
            let (open, close) = suspending_wrap(jspi, site);
            let prefix = if jspi { "async " } else { "" };
            writeln!(
                out,
                "{indent}_bag[{slot_key}] = {open}{prefix}(...args) => {{"
            )?;
            emit_scoped_method_body(
                ctx,
                r,
                s,
                ns,
                &inner_indent,
                true,
                jspi,
                &mem_expr,
                &rlc_expr,
                out,
            )?;
            writeln!(out, "{indent}}}{close};")?;
        }
        ImportRefKind::ResourceDrop(_r) => {
            // Resource drops do not touch caller memory — the wrapper
            // body only removes a handle from the table + drops the JS
            // instance. Installing the root-scope wrapper by reference
            // is byte-correct here; no scope wrap needed.
            writeln!(
                out,
                "{indent}_bag[{slot_key}] = _wasmImports[{ns_key}][{}];",
                js_string(name)
            )?;
        }
    }
    Ok(true)
}

fn emit_one_core_instance(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_primaries: &HashMap<Vec<u32>, ScopePrimary>,
    // Batch 66 (PR 4 Phase B+D) — batch-65 inverse map threaded from
    // `emit_transpile_instantiate` for the 4 wrap sites inside
    // `emit_scoped_bag_wrapper` (scoped-bag Func / ResourceCtor /
    // ResourceMethod / ResourceStatic).
    wit_import_consumers: &BTreeMap<(String, String), BTreeSet<(Vec<u32>, u32)>>,
    // Batch 67 (PR 4 Phase C) — the module's primary core-instance
    // global index, forwarded to `emit_scoped_bag_wrapper` so its
    // wrap-site `resolve_wit_suspend_site` calls can pick between
    // `SuspendSite::LocalDriver` (primary consumer, byte-invariant
    // `_driver.suspend(...)` via D5 alias) and
    // `SuspendSite::PerInstanceDriver` (non-primary consumer,
    // `_drivers[<ci_idx>].suspend(...)`).
    primary_global_idx: u32,
    scope_path: &[u32],
    global_idx: u32,
    inst: &CoreInstanceWiring,
    out: &mut String,
) -> Result<()> {
    match inst {
        CoreInstanceWiring::Instantiate {
            module_index, args, ..
        } => {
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
            writeln!(out, "        _instances[{global_idx}] = _linked.exports;")?;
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
                        // Phase 2g/2h — if the resolved reference reaches
                        // a wasm-exported function in a DIFFERENT
                        // component scope, either wrap it in a JS
                        // closure (Phase 2g scalar shim) or emit a
                        // full lift+lower trampoline (Phase 2h
                        // non-scalar). See `emit_cross_scope_func_ref`.
                        let raw = resolve_core_func_ref(ctx, tree, wiring, scope_path, e.index)?;
                        // C6m §Q7 — pre-compute the boundary_sigs
                        // lookup keys. The bag entry's resolved
                        // expression looks like `_instances[G][fname]`
                        // where `fname` is the source-scope core-
                        // export name; direct-func imports keyed at
                        // extraction under bare `fname` hit on
                        // iteration 1, while instance-wrapped imports
                        // keyed under `"{ns}#{fname}"` need the walk
                        // through `resolve_comp_func_to_wit` to
                        // recover their extractor-side namespace.
                        let candidate_keys = if let Some((_, bare)) = extract_simple_alias_ref(&raw)
                        {
                            boundary_sig_lookup_keys(tree, wiring, scope_path, e.index, &bare)
                        } else {
                            Vec::new()
                        };
                        emit_cross_scope_func_ref(
                            ctx,
                            wiring,
                            scope_primaries,
                            scope_path,
                            &e.name,
                            &raw,
                            &candidate_keys,
                        )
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
                // Phase 2ℓ.10 — if this bag entry points at a
                // `_wasmImports[<ns>][<name>]` wrapper and the bag
                // lives in a non-root scope, the wrapper's hard-coded
                // `_memory` / `_realloc` are wrong for the caller-
                // scope's linear memory. Intercept and emit a scope-
                // bound closure instead. See `emit_scoped_bag_wrapper`.
                //
                // Root-scope bags stay on the historic pass-through
                // path — their consumers ARE root's guest, so
                // `_memory` / `_realloc` already match.
                if !scope_path.is_empty() {
                    if let Some((ns, name)) = parse_wasm_imports_ref(&value_expr) {
                        if emit_scoped_bag_wrapper(
                            ctx,
                            wiring,
                            wit_import_consumers,
                            primary_global_idx,
                            scope_path,
                            &e.name,
                            &ns,
                            &name,
                            "        ",
                            out,
                        )? {
                            continue;
                        }
                    }
                }
                writeln!(
                    out,
                    "        _bag[{name}] = {value_expr};",
                    name = js_string(&e.name),
                )?;
            }
            writeln!(out, "        _instances[{global_idx}] = _bag;")?;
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
        } => resolve_component_func_lower(ctx, tree, wiring, scope_path, *component_func_index),
        CoreFuncProv::ResourceDrop {
            resource_type_index,
        } => {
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
                    let dtor_call =
                        inline_dtor_call_expr(ctx, tree, wiring, &origin_scope, origin_type_index)?;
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
        CoreFuncProv::ResourceNew {
            resource_type_index,
        } => match resolve_resource_type_kind(wiring, scope_path, *resource_type_index)? {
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
        },
        CoreFuncProv::ResourceRep {
            resource_type_index,
        } => match resolve_resource_type_kind(wiring, scope_path, *resource_type_index)? {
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
        },
        CoreFuncProv::AsyncIntrinsic { kind, options } => {
            // Batch 61 Phase B — refuse Gc-flagged async intrinsics
            // (TaskReturn / Stream{Read,Write} / Future{Read,Write} /
            // ErrorContext{New,DebugMessage}) at emit-side dispatch.
            // The `options` here carries the CanonOptions captured at
            // wire time by `map_async_intrinsic` — any Gc opt-in on the
            // intrinsic would need a GC-aware dispatch analog that this
            // repo has not authored. See docs/design-async-phase-c-gc-
            // canon-option-consumer.md §6.
            if options.is_gc_lane {
                bail!(
                    "Gc canonical-option (WASM GC-aware ABI variant) is \
                     not implemented in this transpiler. This is the \
                     fail-loud refusal landed by batch 61 Phase B. \
                     Consumer dimension (capture) is complete; lowering \
                     dimension (Phase D — parallel GC-aware ABI lane in \
                     src/marshal.rs) is externally blocked on upstream \
                     wasmtime CM+GC lowering. See \
                     docs/design-async-phase-c-gc-canon-option-consumer.md §7."
                );
            }
            // Resolve this scope's primary global CI — the scheduler
            // that owns this intrinsic's canonical dispatch. Computed
            // lazily so the callers of resolve_core_func_ref don't need
            // to thread the map through their signatures; the map is
            // small (one entry per scope) and AsyncIntrinsic dispatch
            // is off the sync-only hot path.
            let scope_primaries = detect_scope_primaries(wiring)?;
            let prim_g = scope_primaries
                .get(scope_path)
                .map(|p| p.global_ci)
                .ok_or_else(|| {
                    anyhow!(
                        "transpile: async intrinsic in scope {:?} with no primary — \
                         a canon P3 async intrinsic requires a scheduler-owning \
                         core-instance",
                        scope_path
                    )
                })?;
            emit_async_intrinsic_dispatch(kind, prim_g, wiring, scope_path)
        }
        CoreFuncProv::Other => Err(anyhow!(
            "transpile: core-func {core_func_index} in scope {:?} was minted by an unsupported \
             component-model intrinsic",
            scope_path
        )),
    }
}

/// Phase C C6b test-only shim — expose `emit_async_intrinsic_dispatch`
/// so Layer-1 shape tests can drive the emitter without a
/// composed-async fixture. Mirrors the `wiring_reverse_lookup_for_test`
/// pattern. `AsyncIntrinsicKind` and the helper stay private to the
/// module; the tests reach in through this pub(crate) function.
#[cfg(test)]
pub(crate) fn emit_async_intrinsic_dispatch_task_return_for_test(g: u32) -> String {
    emit_async_intrinsic_dispatch(&AsyncIntrinsicKind::TaskReturn, g, &Wiring::default(), &[])
        .expect("test shim: TaskReturn never fails at emit time (no payload resolver)")
}

/// Phase C C6d test-only shim — drive the FutureNew dispatcher with a
/// synthetic u32 payload so Layer-1 tests can inspect the real (post-
/// stub) shape without a composed-async fixture. Short-circuits
/// `resolve_future_stream_payload_prim` by handing the resolved payload
/// prim directly to `emit_future_or_stream_new_dispatch`.
#[cfg(test)]
pub(crate) fn emit_async_intrinsic_dispatch_future_new_scalar_u32_for_test(g: u32) -> String {
    let sched = format!("(_lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler)");
    emit_future_or_stream_new_dispatch(
        &sched,
        /*is_stream*/ false,
        &WitPrimType::Scalar {
            slots: 1,
            byte_size: 4,
            byte_align: 4,
            float: false,
        },
    )
}

/// Phase C C6d test-only shim — mirror of the u32 FutureNew shim for
/// StreamNew with a u8 payload.
#[cfg(test)]
pub(crate) fn emit_async_intrinsic_dispatch_stream_new_scalar_u8_for_test(g: u32) -> String {
    let sched = format!("(_lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler)");
    emit_future_or_stream_new_dispatch(
        &sched,
        /*is_stream*/ true,
        &WitPrimType::Scalar {
            slots: 1,
            byte_size: 1,
            byte_align: 1,
            float: false,
        },
    )
}

/// Phase C C6e fixup — drive the REAL dispatch entry (through
/// `resolve_future_stream_payload_prim`) with a populated root scope
/// that does NOT contain the target ty-idx, so the resolver returns
/// `None` and the dispatcher fails at emit time (returns Err). Contrast
/// with the `_for_test` shims above which bypass the resolver — those
/// lock the factory-shape invariant; this shim locks the walker-miss
/// → emit-time-Err invariant recovered by C6e Deliverable 6.
///
/// The scope is populated but the target `ty_idx` isn't in the side
/// table (we seed a distinct index), exercising the "walker missed"
/// path — the more discriminating C6e refinement of the empty-scope
/// path the C6d fixup tests used to exercise. See Deviation §7.
#[cfg(test)]
pub(crate) fn emit_async_intrinsic_dispatch_future_new_unresolved_for_test(
    g: u32,
    ty_idx: u32,
) -> Result<String> {
    let mut wiring = Wiring::default();
    let mut scope = ScopeWiring::default();
    // Seed a DIFFERENT ty-idx so the scope's side table is non-empty
    // but the target `ty_idx` is missing — the walker-miss path.
    scope
        .future_stream_payload_prims
        .insert(ty_idx.wrapping_add(1), WitPrimType::Aggregate);
    wiring.scopes.insert(Vec::new(), scope);
    emit_async_intrinsic_dispatch(&AsyncIntrinsicKind::FutureNew { ty_idx }, g, &wiring, &[])
}

/// Phase C C6e fixup — StreamNew mirror of the walker-miss shim.
#[cfg(test)]
pub(crate) fn emit_async_intrinsic_dispatch_stream_new_unresolved_for_test(
    g: u32,
    ty_idx: u32,
) -> Result<String> {
    let mut wiring = Wiring::default();
    let mut scope = ScopeWiring::default();
    scope
        .future_stream_payload_prims
        .insert(ty_idx.wrapping_add(1), WitPrimType::Aggregate);
    wiring.scopes.insert(Vec::new(), scope);
    emit_async_intrinsic_dispatch(&AsyncIntrinsicKind::StreamNew { ty_idx }, g, &wiring, &[])
}

/// Phase C C6e — resolve the payload prim for a `future<T>` / `stream<T>`
/// declared at `ty_idx` in the scope located at `scope_path`.
///
/// Reads the per-scope `future_stream_payload_prims` side table (populated
/// during `extract_boundary_sigs_all_scopes`'s `CT::Defined` arm). Returns
/// `Some(prim)` for scalar or compound (Aggregate) payloads, `None` when
/// the scope doesn't exist or the ty-idx wasn't recorded (walker missed
/// a Future/Stream ComponentDefinedType — a bug — or the type wasn't a
/// future/stream at all).
///
/// The dispatch site at `emit_async_intrinsic_dispatch` reacts to `None`
/// by emitting an emit-time Err (Deliverable 6). `Some(Aggregate)` flows
/// through the elemDesc factory's fallback stub per Deviation §5.
fn resolve_future_stream_payload_prim(
    wiring: &Wiring,
    scope_path: &[u32],
    ty_idx: u32,
) -> Option<WitPrimType> {
    let scope = wiring.scopes.get(scope_path)?;
    scope.future_stream_payload_prims.get(&ty_idx).cloned()
}

/// Phase C C6d — factory that renders the `{ copy, serialize }` object
/// literal from a `WitPrimType`. The scalar arms produce output that
/// LOOKS byte-identical to `element_descriptor_pair` (js.rs L1970) for
/// u8/u16/u32/u64, but is NOT a true shared extraction of that helper
/// because `WitPrimType::Scalar { byte_size, .. }` erases the
/// float-vs-int distinction — `f32` and `u32` both surface as
/// `Scalar { byte_size: 4, .. }`, so this helper cannot dispatch to
/// `_writeF32`/`_readF32` from a `WitPrimType` alone. The design's
/// Fence #6 asked for a single shared helper living in js.rs; the
/// actual dedup requires either widening `WitPrimType` with a float
/// flag or a `ScalarFloat` variant, or threading the underlying
/// `wit_parser::Type` through the resolver. Both are follow-up work
/// (tracked with the C6d walker extension — see
/// `resolve_future_stream_payload_prim`). Until then this helper is
/// deliberately conservative: the byte_size=4 arm emits u32 copy
/// (bit-preserving for f32 loads) but the serialize path would
/// truncate a JS f32 payload — which is why the dispatch site at
/// `emit_async_intrinsic_dispatch` FAIL-LOUDS when the resolver
/// returns `None`, keeping f32/f64 payloads unreachable from this
/// helper in production.
///
/// Aggregate / non-scalar payloads produce a no-op stub (matches the
/// string / Id / ErrorContext arms at js.rs L2011-L2013). Compound-
/// payload rendezvous still fires (peer signals cross the boundary);
/// element data is not copied — a follow-up extends this to real
/// aggregate copies. See design deviation §6.
//
// Phase C C8-consolidate-deserialize-arm (batch 26) — the four active
// pointer-carrying arms (String, LOHST, ErrorContext, LOEC) and the six
// Scalar sub-branches now delegate their object-literal composition to
// `build_pointer_arm` and `build_scalar_arm` respectively. Byte-identity
// of the emitted JS is pinned by the Layer-1 frozen-string witness
// family in src/emit/mod.rs (`p3_c8_consolidate_deserialize_arm_*_output_frozen`).
// See docs/design-async-phase-c8-consolidate-deserialize-arm.md §5.1 Option A.

/// Phase C C8-consolidate-deserialize-arm — shared arm-body builder for
/// pointer-carrying deserialize arms of `element_descriptor_pair_for_prim`.
/// The four fixup-9/10 active arms (String, LOHST, ErrorContext, LOEC)
/// share the copy / copyCross / serialize / deserialize / size / align
/// object-literal skeleton; this helper composes it from caller-supplied
/// per-arm parts. All variation lives in the caller strings:
///
/// * `copy_expr` — body of `copy: (m, src, dst) => …`. Usually
///   `_copyBytes(m, src, m, dst, {N})` for pointer-carrying header
///   arms; ErrorContext irregularly uses
///   `_writeU32(m, dst, _readU32(m, src))` (4-byte handle direct copy).
/// * `copy_cross_sig` — parameter list inside `copyCross: (…) => …`.
///   Six-param default `srcMem, srcOff, dstMem, dstOff, srcRealloc,
///   dstRealloc`; LOHST extends with `srcScopeIdx, dstScopeIdx` (8 params).
/// * `copy_cross_body` — body of the copyCross arrow (any expression).
/// * `deserialize_expr` — body of `deserialize: (m, ptr) => …`. Accepts
///   both bare-helper-call forms (`_liftString(m, ptr)`) and nested-
///   expression forms (`_liftErrorContext(_readU32(m, ptr))`).
/// * `size` / `align` — bytes.
///
/// LOHST's `handle_first` / `handle_borrow` / `handle_resource_scope_idx`
/// fields are interpolated CALLER-SIDE into `copy_cross_body` and
/// `deserialize_expr`, keeping this helper's signature purely string-
/// oriented (per design §11 LOHST-field-interpolation rule).
///
/// Byte-identity of the emitted JS is the acceptance test — the
/// `p3_c8_consolidate_deserialize_arm_*_output_frozen` witnesses in
/// src/emit/mod.rs pin each arm's exact output against a frozen
/// expected string. See
/// docs/design-async-phase-c8-consolidate-deserialize-arm.md §5.1.
fn build_pointer_arm(
    copy_expr: &str,
    copy_cross_sig: &str,
    copy_cross_body: &str,
    deserialize_expr: &str,
    size: u32,
    align: u32,
) -> String {
    format!(
        "{{ copy: (m, src, dst) => {copy_expr}, \
         copyCross: ({copy_cross_sig}) => \
         {copy_cross_body}, \
         serialize: () => {{}}, \
         deserialize: (m, ptr) => {deserialize_expr}, \
         size: {size}, align: {align} }}"
    )
}

/// Phase C C8-consolidate-deserialize-arm — shared arm-body builder for
/// the six Scalar sub-branches of `element_descriptor_pair_for_prim`.
/// Each scalar arm's shape is `copy(_writeN(m, dst, _readN(m, src))) +
/// serialize(_writeN(m, dst, val)) + deserialize(_readN(m, ptr))` — no
/// copyCross / size / align fields (Fence #7 fixture 45 byte-identity —
/// see `p3_c6i_element_descriptor_pair_for_prim_scalar_u32_no_size_align_field`
/// and `p3_c6j_element_descriptor_pair_for_prim_scalar_u32_no_copy_cross_field`).
/// See docs/design-async-phase-c8-consolidate-deserialize-arm.md §5.1.
fn build_scalar_arm(read_op: &str, write_op: &str) -> String {
    format!(
        "{{ copy: (m, src, dst) => {write_op}(m, dst, {read_op}(m, src)), \
         serialize: (m, val, dst) => {write_op}(m, dst, val), \
         deserialize: (m, ptr) => {read_op}(m, ptr) }}"
    )
}

pub(crate) fn element_descriptor_pair_for_prim(prim: &WitPrimType) -> String {
    match prim {
        WitPrimType::Scalar { byte_size, float, .. } => match (byte_size, float) {
            (1, _) => build_scalar_arm("_readU8", "_writeU8"),
            (2, _) => build_scalar_arm("_readU16", "_writeU16"),
            (4, false) => build_scalar_arm("_readU32", "_writeU32"),
            (4, true) => build_scalar_arm("_readF32", "_writeF32"),
            (8, false) => build_scalar_arm("_readU64", "_writeU64"),
            (8, true) => build_scalar_arm("_readF64", "_writeF64"),
            _ => "{ copy: () => {}, serialize: () => {}, \
                    deserialize: (m, ptr) => { throw new Error(\"elemDesc.deserialize fallback: unhandled Scalar byte_size at fixup-8\"); } }"
                .to_string(),
        },
        // Phase C C6g / C6i — aggregate payload with resolvable byte layout.
        // Emits a symmetric memcpy pair (`copy` for memory-to-memory
        // rendezvous, `serialize` for JS-value-to-memory when a caller
        // invokes futureNewFromPromise) AND trailing `size` / `align`
        // fields so the runtime `_bridgeEndpoint` scratch at
        // src/marshal.rs:880 can allocate a slot that fits the payload
        // (C6i lifted the C6g `size <= 8` cap — the runtime now reads
        // elemDesc.size / elemDesc.align with 8/8 fallbacks).
        //
        // Phase C C8-runtime-fixup-8 — Touch-point A. `RecordPod`
        // widens with a `deserialize` closure per BRANCH-B.compound-in-arc:
        // when the aggregate is a uniform-width u32 or u64 slot tuple
        // (`align == 4 && size == flat_slots * 4` or `align == 8 &&
        // size == flat_slots * 8`), emit an inline per-field lift as an
        // indexable object literal (`{ 0: _readU32(m, ptr + 0),
        // 1: _readU32(m, ptr + 4), ... }`) so the round-trip drivers'
        // `value?.[0]` / `value?.[1]` accessors resolve correctly for
        // fixtures 46 (8-byte u32 pair) and 47 (12-byte u32 triple).
        // Non-uniform aggregates fall back to a fail-loud throw per C6b
        // discipline — a follow-up fixup lands per-field type-aware
        // synthesis once the walker carries field-type info.
        WitPrimType::RecordPod { size, align, flat_slots } => {
            let deserialize = if *align == 4 && *flat_slots > 0 && *size == *flat_slots * 4 {
                let mut fields = String::from("({ ");
                for i in 0..*flat_slots {
                    let off = i * 4;
                    fields.push_str(&format!("{i}: _readU32(m, ptr + {off}), "));
                }
                fields.push_str("})");
                format!("(m, ptr) => {fields}")
            } else if *align == 8 && *flat_slots > 0 && *size == *flat_slots * 8 {
                let mut fields = String::from("({ ");
                for i in 0..*flat_slots {
                    let off = i * 8;
                    fields.push_str(&format!("{i}: _readU64(m, ptr + {off}), "));
                }
                fields.push_str("})");
                format!("(m, ptr) => {fields}")
            } else {
                format!(
                    "(m, ptr) => {{ throw new Error(\"elemDesc.deserialize fallback: \
                     unhandled RecordPod (size={size}, align={align}, flat_slots={flat_slots}) at fixup-8\"); }}"
                )
            };
            format!(
                "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                    serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
                    deserialize: {deserialize}, \
                    size: {size}, align: {align} }}"
            )
        }
        WitPrimType::RecordAggregate { size, align } => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
                deserialize: (m, ptr) => {{ throw new Error(\"elemDesc.deserialize fallback: \
                 unhandled RecordAggregate (size={size}, align={align}) at fixup-8\"); }}, \
                size: {size}, align: {align} }}"
        ),
        WitPrimType::Variant { size, align, .. } => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
                deserialize: (m, ptr) => {{ throw new Error(\"elemDesc.deserialize fallback: \
                 unhandled Variant (size={size}, align={align}) at fixup-8\"); }}, \
                size: {size}, align: {align} }}"
        ),
        WitPrimType::Flags { size, align } => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
                deserialize: (m, ptr) => {{ throw new Error(\"elemDesc.deserialize fallback: \
                 unhandled Flags (size={size}, align={align}) at fixup-8\"); }}, \
                size: {size}, align: {align} }}"
        ),
        WitPrimType::Enum { size, align, .. } => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}), \
                deserialize: (m, ptr) => {{ throw new Error(\"elemDesc.deserialize fallback: \
                 unhandled Enum (size={size}, align={align}) at fixup-8\"); }}, \
                size: {size}, align: {align} }}"
        ),
        // Phase C C6j — pointer-carrying payloads gain a copyCross
        // closure for the cross-memory bridge pump. `copy` remains a
        // same-memory header memcpy (used inside Scheduler methods for
        // same-scope future/stream reads/writes); `copyCross` is invoked
        // by _bridgeEndpoint when srcMem !== dstMem. See
        // docs/design-async-phase-c6j-cross-memory-payloads.md §2.
        // Phase C C8-runtime-fixup-9 — String deserialize now lifts to a JS
        // string via `_liftString` (marshal.rs prelude). The (ptr, len) header
        // at `ptr` was rewritten to point into `m` (the scheduler's own memory)
        // by the cross-scope pump's `_copyString` closure at fixup-8; the body
        // bytes are UTF-8 encoded per the canonical ABI. See design
        // docs/design-async-phase-c8-runtime-fixup-9.md §4 Touch-point A1.
        WitPrimType::String => build_pointer_arm(
            "_copyBytes(m, src, m, dst, 8)",
            "srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc",
            "_copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc)",
            "_liftString(m, ptr)",
            8, 4,
        ),
        WitPrimType::ListPod { elem_size, elem_align } => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                    _copyListPod(srcMem, srcOff, dstMem, dstOff, dstRealloc, {elem_size}, {elem_align}), \
                serialize: () => {{}}, \
                deserialize: (m, ptr) => {{ throw new Error(\"elemDesc.deserialize fallback: unhandled ListPod at fixup-8\"); }}, \
                size: 8, align: 4 }}"
        ),
        WitPrimType::ListOfString => "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                                        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                                            _copyListOfString(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                                        serialize: () => {}, \
                                        deserialize: (m, ptr) => { throw new Error(\"elemDesc.deserialize fallback: unhandled ListOfString at fixup-8\"); }, \
                                        size: 8, align: 4 }".to_string(),
        // Phase C C8-runtime-fixup-9 — ListOfHandleStringTuple deserialize lifts
        // to an Array<[handle-value, string]> via `_liftListOfHandleStringTuple`
        // (marshal.rs prelude). Tuple layout is 12 bytes per element at align 4;
        // `handle_first` discriminates (handle @ 0, string @ 4/8) vs (string @
        // 0/4, handle @ 8). Handles resolve via `_translateHandle` with a same-
        // scope hint (handleScopeIdx, handleScopeIdx) — under the wac-plug
        // shared-table lane at marshal.rs:511-513 this short-circuits and
        // returns the source handle unchanged, preserving JS-side handle
        // identity across the bridged-endpoint boundary. See design
        // docs/design-async-phase-c8-runtime-fixup-9.md §4 Touch-point A2.
        WitPrimType::ListOfHandleStringTuple {
            handle_first,
            handle_borrow,
            handle_resource_scope_idx,
        } => build_pointer_arm(
            "_copyBytes(m, src, m, dst, 8)",
            "srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx",
            &format!("_copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, {handle_first}, {handle_borrow}, {handle_resource_scope_idx}, srcScopeIdx, dstScopeIdx)"),
            &format!("_liftListOfHandleStringTuple(m, ptr, {handle_first}, {handle_borrow}, {handle_resource_scope_idx})"),
            8, 4,
        ),
        WitPrimType::ListOfStringStringTuple => "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                                                   copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                                                       _copyListOfStringStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                                                   serialize: () => {}, \
                                                   deserialize: (m, ptr) => { throw new Error(\"elemDesc.deserialize fallback: unhandled ListOfStringStringTuple at fixup-8\"); }, \
                                                   size: 8, align: 4 }".to_string(),
        WitPrimType::ResultListErr { elem_size, elem_align, err_size, size, align, disc_size, payload_off, .. } => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                    _copyResultListErr(srcMem, srcOff, dstMem, dstOff, dstRealloc, \
                                       {elem_size}, {elem_align}, {err_size}, {disc_size}, {payload_off}), \
                serialize: () => {{}}, \
                deserialize: (m, ptr) => {{ throw new Error(\"elemDesc.deserialize fallback: unhandled ResultListErr at fixup-8\"); }}, \
                size: {size}, align: {align} }}"
        ),
        // Phase C C6h — error-context handle. Structurally a 4-byte
        // u32; `copy` is a verbatim same-memory u32 memcpy (writer
        // relinquished, reader gained — one handle). `copyCross` calls
        // _bridgeErrorContext which bumps the refcount on the unified
        // module-scope `_errCtxTable` so the dst peer can drop
        // independently. See
        // docs/design-async-phase-c6h-error-context-bridge.md §2.
        //
        // Phase C C8-runtime-fixup-10 — ErrorContext deserialize lifts
        // to a JS `ErrorContext` instance via `_liftErrorContext`
        // (JS_RUNTIME prelude, marshal.rs:133-...).
        //
        // Batch 20 dual-table-migration (RESOLVED) — the previous
        // dual-table split (JS_RUNTIME `_errCtxTable` refcount-less vs
        // JS_P3_WAITABLES `_errCtxRefcountTable` refcounted) was folded
        // into a single unified `_errCtxTable` in JS_RUNTIME whose slot
        // shape is `{ instance: ErrorContext, refcount }`. Both
        // wrapper-side `_liftErrorContext` and cross-scope bridged
        // `_bridgeErrorContext` now resolve through the same table, so
        // the message-lossy `new ErrorContext("errctx#" + handle)`
        // soft fallback (Finding-1 / Finding-2) is REMOVED — the
        // producer message round-trips end-to-end. See
        // docs/design-async-phase-c-dual-table-migration.md §5.
        WitPrimType::ErrorContext => build_pointer_arm(
            "_writeU32(m, dst, _readU32(m, src))",
            "srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc",
            "_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)",
            "_liftErrorContext(_readU32(m, ptr))",
            4, 4,
        ),
        // Phase C C6h-follow-2 — list<error-context>. Outer header
        // (ptr, len) at 8/4; body per-element 4-byte handles. `copy`
        // is a same-memory 8-byte header memcpy (fine — same-scope
        // rendezvous keeps both peers on the shared unified
        // `_errCtxTable` and no per-element bump is needed for a MOVE);
        // `copyCross` delegates to `_copyListOfErrorContext` which
        // walks the body and per-element invokes `_bridgeErrorContext`.
        // See docs/design-async-phase-c6h-follow-2-list-error-context.md §6.
        //
        // Phase C C8-runtime-fixup-10 — ListOfErrorContext deserialize
        // lifts to an Array<ErrorContext> via `_liftListOfErrorContext`
        // (marshal.rs prelude, new this arc). Outer 8-byte header at
        // `ptr` is `(list_ptr:u32, list_len:u32)`; body is `list_len`
        // per-element 4-byte error-context handles at align 4. Per-
        // element lift delegates to `_liftErrorContext`
        // (marshal.rs:133-137) which returns an `ErrorContext`
        // instance. Symmetric with `_copyListOfErrorContext`
        // (marshal.rs:1268) both in header layout and per-element
        // walk. See docs/design-async-phase-c8-runtime-fixup-10.md §5
        // Touch-point A2.
        WitPrimType::ListOfErrorContext => build_pointer_arm(
            "_copyBytes(m, src, m, dst, 8)",
            "srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc",
            "_copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc)",
            "_liftListOfErrorContext(m, ptr)",
            8, 4,
        ),
        // Remaining pointer-carrying arms (Handle, Aggregate, Endpoint)
        // still degrade to the no-op stub — cross-memory handle
        // translation and generic-aggregate transfer are deferred to
        // C6k / a later arc. See docs/design-async-phase-c6j-*.md §Follow-up.
        _ => "{ copy: () => {}, serialize: () => {}, \
                deserialize: (m, ptr) => { throw new Error(\"elemDesc.deserialize fallback: unhandled prim type (Handle/Aggregate/Endpoint) at fixup-8\"); } }".to_string(),
    }
}

/// Phase C C6d — render `() => sched.futureNew(elemDesc)` /
/// `() => sched.streamNew(elemDesc)` for the FutureNew / StreamNew
/// dispatch. Factored out of `emit_async_intrinsic_dispatch` so the
/// test shim can short-circuit the payload resolver by handing a
/// synthesized `WitPrimType` directly.
///
/// C8-runtime-fixup-1: pack `[readable, writable]` to i64 at the wire
/// boundary — wasm import is `(result i64)` per P3 canonical ABI; a
/// raw array would `BigInt([r,w])` → `BigInt("r,w")` → SyntaxError.
/// Encoding matches WAT-side unpack (low 32 = readable via
/// `i32.wrap_i64`; high 32 = writable via `i64.shr_u 32; i32.wrap_i64`
/// — see `tests/fixtures/wat/45-runtime.wat:84-95`). Pack lives on the
/// emit side (not `Scheduler.futureNew` / `Scheduler.streamNew`) so the
/// three JS-internal callers that destructure the array shape
/// (`_bridgeEndpoint`, `futureNewFromPromise`, `streamNewFromAsyncIterable`
/// in `src/marshal.rs`) keep working. See
/// `docs/design-async-phase-c8-runtime-fixup-1.md` §Fence #1 / #RF-3.
fn emit_future_or_stream_new_dispatch(
    sched: &str,
    is_stream: bool,
    payload: &WitPrimType,
) -> String {
    let elem_desc = element_descriptor_pair_for_prim(payload);
    let method = if is_stream { "streamNew" } else { "futureNew" };
    format!(
        "() => {{ const _p = {sched}.{method}({elem_desc}); \
         return (BigInt(_p[1]) << 32n) | BigInt(_p[0]); }}"
    )
}

/// Phase C C6b — emit the JS closure that dispatches a P3 canonical
/// async intrinsic core-func through the scope's Scheduler.
///
/// Shape: `(_lookupScheduler(_schedulers, _instances[<primary_g>]) ??
/// _scheduler).<method>(...)` — reads the per-instance scheduler map at
/// CALL time and falls back to the ambient `_scheduler` alias when the
/// map is empty (defensive; C6a guarantees non-empty for async surfaces
/// but the fallback preserves the single-instance shape). The closure's
/// arity matches the wasm import signature the guest sees for each
/// intrinsic; the Scheduler methods (added in C6b Step 2) accept the
/// wire arguments verbatim.
///
/// C6d: FutureNew / StreamNew resolve the payload prim via
/// `resolve_future_stream_payload_prim` and route through the shared
/// `emit_future_or_stream_new_dispatch` factory; the C6b fail-loud
/// stub is gone.
///
/// C6e: returns `Result<String>` so a walker-miss at FutureNew /
/// StreamNew (resolver returns None → the ty-idx wasn't in the scope's
/// `future_stream_payload_prims` side table) fails at emit time,
/// recovering the C6b "unresolved intrinsics must fail at first-use,
/// not silently corrupt data" discipline. The bubbled Err reaches
/// `resolve_core_func_ref` and aborts the whole transpile pass with a
/// diagnostic naming the intrinsic + ty-idx + resolver function. See
/// docs/design-async-phase-c6e-walker-endpoint-widening.md Deviation §6.
fn emit_async_intrinsic_dispatch(
    kind: &AsyncIntrinsicKind,
    g: u32,
    wiring: &Wiring,
    scope_path: &[u32],
) -> Result<String> {
    use AsyncIntrinsicKind as K;
    let sched = format!("(_lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler)");
    Ok(match kind {
        K::TaskReturn => format!("(...args) => {sched}.taskReturn(...args)"),
        K::TaskCancel => format!("() => {sched}.taskCancel()"),
        K::SubtaskDrop => format!("(h) => {sched}.subtaskDrop(h)"),
        K::SubtaskCancel { async_ } => {
            format!("(h) => {sched}.subtaskCancel(h, {async_})")
        }
        K::BackpressureInc => format!("() => {sched}.backpressureInc()"),
        K::BackpressureDec => format!("() => {sched}.backpressureDec()"),
        K::ContextGet { ty: _, slot } => {
            format!("() => {sched}.contextGet({slot})")
        }
        K::ContextSet { ty: _, slot } => {
            format!("(v) => {sched}.contextSet({slot}, v)")
        }
        K::ThreadYield { cancellable } => {
            format!("async () => {sched}.threadYield({cancellable})")
        }
        K::WaitableSetNew => format!("() => {sched}.waitableSetNew()"),
        K::WaitableSetDrop => format!("(h) => {sched}.waitableSetDrop(h)"),
        K::WaitableJoin => format!("(s, w) => {sched}.waitableJoin(s, w)"),
        K::WaitableSetWait { cancellable, .. } => {
            format!("async (s, p) => {sched}.waitableSetWait(s, p, {cancellable})")
        }
        K::WaitableSetPoll { cancellable, .. } => {
            format!("(s, p) => {sched}.waitableSetPoll(s, p, {cancellable})")
        }
        // Phase C C6e — real FutureNew / StreamNew dispatch. Resolves
        // the payload prim from the scope's `future_stream_payload_prims`
        // side table (populated by extract_boundary_sigs_all_scopes) and
        // routes through the shared `emit_future_or_stream_new_dispatch`
        // factory. When the resolver returns `None` (walker missed a
        // Future/Stream ComponentDefinedType at that ty-idx — a bug),
        // we FAIL AT EMIT TIME with a bubbled Err rather than emitting
        // a runtime JS throw closure, restoring the C6b discipline of
        // catching unresolved intrinsics at transpile rather than at
        // first invocation. Design deviation §6.
        //
        // The "compound payload degrades to no-op stub" clause
        // (Deviation §5) still applies to RESOLVED payload prims whose
        // scalar arm cannot be filled in — the walker returns
        // `Some(Aggregate)` for those, which flows through
        // `element_descriptor_pair_for_prim`'s fallback arm.
        K::FutureNew { ty_idx } | K::StreamNew { ty_idx } => {
            let is_stream = matches!(kind, K::StreamNew { .. });
            match resolve_future_stream_payload_prim(wiring, scope_path, *ty_idx) {
                Some(payload) => emit_future_or_stream_new_dispatch(&sched, is_stream, &payload),
                None => {
                    let variant = if is_stream {
                        "stream.new"
                    } else {
                        "future.new"
                    };
                    return Err(anyhow!(
                        "transpile: canon {variant} in scope {scope_path:?} references \
                         payload type index {ty_idx} that was not resolved by \
                         resolve_future_stream_payload_prim — either the payload is a \
                         compound aggregate (Deviation §5; not yet supported) or the type \
                         walker missed a Future/Stream ComponentDefinedType at that ty-idx"
                    ));
                }
            }
        }
        K::FutureRead => format!("(h, p) => {sched}.futureRead(h, p, 1)"),
        K::FutureWrite => format!("(h, p) => {sched}.futureWrite(h, p, 1)"),
        K::FutureCancelRead { async_ } => {
            format!("(h) => {sched}.futureCancelRead(h, {async_})")
        }
        K::FutureCancelWrite { async_ } => {
            format!("(h) => {sched}.futureCancelWrite(h, {async_})")
        }
        K::FutureDropReadable => format!("(h) => {sched}.futureDropReadable(h)"),
        K::FutureDropWritable => format!("(h) => {sched}.futureDropWritable(h)"),
        K::StreamRead => format!("(h, p, n) => {sched}.streamRead(h, p, n)"),
        K::StreamWrite => format!("(h, p, n) => {sched}.streamWrite(h, p, n)"),
        K::StreamCancelRead { async_: _ } => {
            format!("(h) => {sched}.streamCancelRead(h)")
        }
        K::StreamCancelWrite { async_: _ } => {
            format!("(h) => {sched}.streamCancelWrite(h)")
        }
        K::StreamDropReadable => format!("(h) => {sched}.streamDropReadable(h)"),
        K::StreamDropWritable => format!("(h) => {sched}.streamDropWritable(h)"),
        K::ErrorContextNew => {
            format!("(p, l) => {sched}.errorContextNewFromMemory(p, l)")
        }
        K::ErrorContextDebugMessage => {
            format!("(h, p) => {sched}.errorContextDebugMessageToMemory(h, p)")
        }
        K::ErrorContextDrop => format!("(h) => {sched}.errorContextDrop(h)"),
    })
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
                    .find(|i| i.component_path.is_empty() && i.index_in_component == *import_index)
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
                if errs.is_empty() {
                    String::from("<no Instance-typed exports>")
                } else {
                    errs.join("; ")
                }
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
            resolve_instance_indirection(_ctx, _tree, wiring, &inner_scope, inner_idx, export_name)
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
            resolve_typed_export_of_instance(wiring, scope_path, component_instance_index, &name)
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
            let arg = outer_rec
                .args
                .iter()
                .find(|a| a.name == ns)
                .ok_or_else(|| {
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
        } => {
            resolve_typed_export_of_instance(wiring, scope_path, source_comp_inst_index, type_name)
        }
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

/// Walk-correctness #3 Step 3 — read every outer activation of
/// `nested_scope` from the [`Wiring::activations_of`] reverse index.
/// Returns an empty `Vec` for root (`Vec::new()`) OR for a nested
/// scope defined-but-never-instantiated (dead code). Callers that
/// need a single activation must use the guarded [`find_activating_instantiate`]
/// singular helper below.
fn find_activating_instantiates(
    wiring: &Wiring,
    nested_scope: &[u32],
) -> Vec<(Vec<u32>, ComponentInstantiationRec)> {
    wiring
        .activations_of
        .get(nested_scope)
        .map(|v| {
            v.iter()
                .map(|a| (a.outer_scope.clone(), a.rec.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// Locate the outer scope + `ComponentInstantiationRec` that activated
/// `nested_scope`. Every nested scope (except root) is activated by
/// exactly one `ComponentInstance::Instantiate` in its immediate outer
/// scope on the fixtures the forward walk supports today; the walker
/// assigns component_paths matching the invocation order, so the
/// mapping is unique under that assumption.
///
/// Walk-correctness #3 Step 3 — this helper bails loud when
/// `activations_of[nested_scope].len() != 1`. Multi-activation of a
/// nested component is a spec-legal shape the reverse walk handles
/// (via [`find_activating_instantiates`]), but the forward walk
/// emitter has not yet been taught to emit per-activation core
/// instances (see docs/design-async-phase-b-walk-correctness-3.md).
/// Callers on the reverse-walk side must use the plural helper.
fn find_activating_instantiate(
    wiring: &Wiring,
    nested_scope: &[u32],
) -> Result<(Vec<u32>, ComponentInstantiationRec)> {
    if nested_scope.is_empty() {
        return Err(anyhow!(
            "transpile: cannot find activating instantiate for the root scope"
        ));
    }
    let activations = find_activating_instantiates(wiring, nested_scope);
    if activations.is_empty() {
        let outer: Vec<u32> = nested_scope[..nested_scope.len() - 1].to_vec();
        return Err(anyhow!(
            "transpile: no ComponentInstance::Instantiate in outer scope {:?} \
             with nested_path == {:?}",
            outer,
            nested_scope
        ));
    }
    // Ambiguity: forward walk cannot pick without duplicating core-
    // instance state. Fail loud rather than silently mis-wire the
    // first activation. Walk-correctness #3 Step 11 — the diagnostic
    // must return via the anyhow `Err` path (NOT panic via
    // debug_assert) so tests can drive
    // `forward_walk_bails_on_multi_activation` under both debug
    // and release profiles and thread the error through the normal
    // `?` chain in `emit_with_options`.
    if activations.len() > 1 {
        let ids: Vec<u32> = activations.iter().map(|(_, r)| r.activation_id).collect();
        return Err(anyhow!(
            "transpile: nested scope {:?} has {} activations; forward walk cannot \
             disambiguate (activations={:?}). Multi-activation of nested components is \
             not yet supported by the emitter — file a bug",
            nested_scope,
            activations.len(),
            ids
        ));
    }
    Ok(activations.into_iter().next().unwrap())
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
            if let CanonFunctionWiring::Lift { options, .. } = cf {
                if options.is_gc_lane {
                    bail!(
                        "Gc canonical-option (WASM GC-aware ABI variant) is \
                         not implemented in this transpiler. This is the \
                         fail-loud refusal landed by batch 61 Phase B. \
                         Consumer dimension (capture) is complete; lowering \
                         dimension (Phase D — parallel GC-aware ABI lane in \
                         src/marshal.rs) is externally blocked on upstream \
                         wasmtime CM+GC lowering. See \
                         docs/design-async-phase-c-gc-canon-option-consumer.md §7."
                    );
                }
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
                        let realloc_name = options.realloc_core_index.and_then(|f_idx| {
                            resolve_realloc_export_name(scope, f_idx).ok().flatten()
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
        if let Some(CoreInstanceWiring::Instantiate { .. }) =
            scope.core_instances.get(*local_idx as usize)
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
    // Return the RAW alias reference (no shim wrap). The caller's
    // `maybe_wrap_top_level_export` (Phase 2h) decides whether to
    // upgrade to a trampoline or fall back to the Phase 2g shim.
    let expr = resolve_component_func_value(ctx, tree, wiring, &[], export.index)?;
    Ok(Some(expr))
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
    // Return the RAW reference; caller (Phase 2h) wraps as needed.
    match resolve_export_of_instance(ctx, tree, wiring, &[], iface.index, fname) {
        Ok(expr) => Ok(Some(expr)),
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

/// Phase C C8-runtime-fixup-8 — resolve the (instance_index, export_name)
/// pair for a realloc core-func. Under the imported-memory pattern
/// (fixtures 45-47 runtime WATs), the canon-lift's `(realloc …)` option
/// aliases to an export on the MAIN core module while the `(memory …)`
/// option aliases to a memory-host core module — the two instances
/// differ. `resolve_realloc_export_name` returns only the export name;
/// this sibling helper additionally surfaces the source instance index
/// so `ScopePrimary` can emit `_scopeRealloc[k]` sourcing realloc from
/// the correct instance (not the memory-host, which lacks cabi_realloc).
fn resolve_realloc_alias(scope: &ScopeWiring, core_func_idx: u32) -> Option<(u32, String)> {
    let prov = scope.core_func_provenance.get(core_func_idx as usize)?;
    match prov {
        CoreFuncProv::Alias {
            instance_index,
            export_name,
        } => Some((*instance_index, export_name.clone())),
        _ => None,
    }
}

// ============================================================
//  Phase 2h — per-scope memory/realloc + cross-scope trampolines
// ============================================================

/// A stable JS-string key for a scope path. Root is `"root"`; nested
/// scopes are `"cN_M_..."` mirroring [`module_map_key`]'s convention so
/// the two symbol spaces read consistently in a debugger.
fn scope_key_str(scope_path: &[u32]) -> String {
    if scope_path.is_empty() {
        String::from("root")
    } else {
        let mut s = String::from("c");
        for (i, p) in scope_path.iter().enumerate() {
            if i > 0 {
                s.push('_');
            }
            let _ = write!(&mut s, "{p}");
        }
        s
    }
}

/// Per-scope primary detection — one scope, one primary.
///
/// The scope's primary is the core-instance backing that scope's
/// canon-lifts' memory + realloc (the destination component's
/// canonical-ABI ground). Falls back to the LAST real Instantiate in
/// the scope's emission order when no canon-lift declared memory
/// (scalar-only scopes with no memory-touching lifts).
#[derive(Debug, Clone)]
struct ScopePrimary {
    /// Global core-instance index backing this scope's memory.
    global_ci: u32,
    /// Export name for `WebAssembly.Memory` on that core-instance.
    /// `None` if the scope has no memory-touching canon-lifts and
    /// falls back to the naive `"memory"` export name at emit time.
    memory_export_name: Option<String>,
    /// Export name for `cabi_realloc` on the REALLOC-hosting core-instance.
    /// `None` triggers the naive fallback (`cabi_realloc || realloc`).
    realloc_export_name: Option<String>,
    /// Phase C C8-runtime-fixup-8 — global core-instance index that
    /// actually EXPORTS the realloc function. Under the imported-memory
    /// pattern (fixture 45-47 runtime WATs), the canon-lift's memory
    /// option points to a memory-host module while its realloc option
    /// points to the MAIN module — the two live on different global
    /// core-instance indices. When `None`, defaults to `global_ci`.
    realloc_global_ci: Option<u32>,
}

/// Walk every scope and detect its primary — the memory+realloc source
/// for that scope's cross-scope trampolines. Consumed by
/// [`emit_scope_primary_registry`] and by cross-scope trampoline
/// emission at the from-exports boundary.
fn detect_scope_primaries(wiring: &Wiring) -> Result<HashMap<Vec<u32>, ScopePrimary>> {
    let mut out: HashMap<Vec<u32>, ScopePrimary> = HashMap::new();
    let mut scope_keys: Vec<Vec<u32>> = wiring.scopes.keys().cloned().collect();
    scope_keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    for scope_path in &scope_keys {
        let scope = wiring.scope(scope_path)?;
        // Prefer a canon-lift with an explicit memory option.
        let mut chosen: Option<ScopePrimary> = None;
        for cf in &scope.canon_functions {
            if let CanonFunctionWiring::Lift { options, .. } = cf {
                if options.is_gc_lane {
                    bail!(
                        "Gc canonical-option (WASM GC-aware ABI variant) is \
                         not implemented in this transpiler. This is the \
                         fail-loud refusal landed by batch 61 Phase B. \
                         Consumer dimension (capture) is complete; lowering \
                         dimension (Phase D — parallel GC-aware ABI lane in \
                         src/marshal.rs) is externally blocked on upstream \
                         wasmtime CM+GC lowering. See \
                         docs/design-async-phase-c-gc-canon-option-consumer.md §7."
                    );
                }
                if let Some(mem_idx) = options.memory_core_index {
                    if let Some(CoreMemoryProv::Alias {
                        instance_index,
                        export_name,
                    }) = scope.core_memory_provenance.get(mem_idx as usize)
                    {
                        let g = wiring.global_ci(scope_path, *instance_index)?;
                        // Phase C C8-runtime-fixup-8 — resolve realloc's
                        // source instance separately from memory's under
                        // the imported-memory pattern where the two live
                        // on different core instances.
                        let (realloc_name, realloc_g) = options
                            .realloc_core_index
                            .and_then(|f_idx| resolve_realloc_alias(scope, f_idx))
                            .and_then(|(inst_idx, name)| {
                                wiring
                                    .global_ci(scope_path, inst_idx)
                                    .ok()
                                    .map(|rg| (Some(name), Some(rg)))
                            })
                            .unwrap_or((None, None));
                        chosen = Some(ScopePrimary {
                            global_ci: g,
                            memory_export_name: Some(export_name.clone()),
                            realloc_export_name: realloc_name,
                            realloc_global_ci: realloc_g,
                        });
                        break;
                    }
                }
            }
        }
        // Phase 2j — second fallback: walk `core_memory_provenance`
        // and pick the first Alias{instance_index, export_name} entry.
        // Covers wac-plug'd components whose canon-lift boundary is
        // scalar-only (no `(memory ...)` option) but which still have
        // a memory alias to a real instance (the socket's $main module
        // in 98's fixture; the primary-picker's canon-lift path can't
        // reach it because the lift emits no memory option, but the
        // scope's core_memory_provenance records the alias).
        if chosen.is_none() {
            for prov in &scope.core_memory_provenance {
                if let CoreMemoryProv::Alias {
                    instance_index,
                    export_name,
                } = prov
                {
                    if let Ok(g) = wiring.global_ci(scope_path, *instance_index) {
                        // Refuse Gc-flagged Lifts before consuming their
                        // realloc slot on the fallback path. Redundant
                        // with the first-pass primary check above, but
                        // locks the fail-loud discipline against a future
                        // refactor that removes the outer check. Batch 61
                        // Phase B — see docs/design-async-phase-c-gc-
                        // canon-option-consumer.md §6.
                        for cf in &scope.canon_functions {
                            if let CanonFunctionWiring::Lift { options, .. } = cf {
                                if options.is_gc_lane {
                                    bail!(
                                        "Gc canonical-option (WASM GC-aware ABI variant) is \
                                         not implemented in this transpiler. This is the \
                                         fail-loud refusal landed by batch 61 Phase B. \
                                         Consumer dimension (capture) is complete; lowering \
                                         dimension (Phase D — parallel GC-aware ABI lane in \
                                         src/marshal.rs) is externally blocked on upstream \
                                         wasmtime CM+GC lowering. See \
                                         docs/design-async-phase-c-gc-canon-option-consumer.md §7."
                                    );
                                }
                            }
                        }
                        // Realloc: try to find an aliased realloc-like
                        // export on the same instance (via canon
                        // functions or by naming convention).
                        let (realloc_name, realloc_g) = scope
                            .canon_functions
                            .iter()
                            .find_map(|cf| match cf {
                                CanonFunctionWiring::Lift { options, .. } => options
                                    .realloc_core_index
                                    .and_then(|f_idx| resolve_realloc_alias(scope, f_idx)),
                                _ => None,
                            })
                            .and_then(|(inst_idx, name)| {
                                wiring
                                    .global_ci(scope_path, inst_idx)
                                    .ok()
                                    .map(|rg| (Some(name), Some(rg)))
                            })
                            .unwrap_or((None, None));
                        chosen = Some(ScopePrimary {
                            global_ci: g,
                            memory_export_name: Some(export_name.clone()),
                            realloc_export_name: realloc_name,
                            realloc_global_ci: realloc_g,
                        });
                        break;
                    }
                }
            }
        }
        // Fallback: last real Instantiate in the scope's local space.
        if chosen.is_none() {
            for local_idx in (0..scope.core_instances.len()).rev() {
                if let Some(CoreInstanceWiring::Instantiate { .. }) =
                    scope.core_instances.get(local_idx)
                {
                    if let Ok(g) = wiring.global_ci(scope_path, local_idx as u32) {
                        chosen = Some(ScopePrimary {
                            global_ci: g,
                            memory_export_name: None,
                            realloc_export_name: None,
                            realloc_global_ci: None,
                        });
                        break;
                    }
                }
            }
        }
        if let Some(p) = chosen {
            out.insert(scope_path.clone(), p);
        }
    }
    Ok(out)
}

/// Emit the `_scopeMem` / `_scopeRealloc` maps at the top of
/// `instantiate()`. Consumed by cross-scope trampolines emitted in
/// from-exports bags — each trampoline captures its source and
/// destination scope's memory + realloc through these maps.
fn emit_scope_primary_registry(
    primaries: &HashMap<Vec<u32>, ScopePrimary>,
    out: &mut String,
) -> Result<()> {
    writeln!(out)?;
    writeln!(
        out,
        "    // Phase 2h — per-scope memory + realloc registry (source of \
         cross-scope trampoline captures)."
    )?;
    writeln!(out, "    const _scopeMem = {{}};")?;
    writeln!(out, "    const _scopeRealloc = {{}};")?;
    let mut keys: Vec<&Vec<u32>> = primaries.keys().collect();
    keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    for scope_path in keys {
        let prim = &primaries[scope_path];
        let key = scope_key_str(scope_path);
        let mem_expr = match &prim.memory_export_name {
            Some(name) => format!(
                "_instances[{g}][{k}]",
                g = prim.global_ci,
                k = js_string(name)
            ),
            None => format!("_instances[{g}].memory", g = prim.global_ci),
        };
        // Phase C C8-runtime-fixup-8 — realloc may live on a DIFFERENT
        // core-instance than memory under the imported-memory pattern.
        // Source realloc from `realloc_global_ci` when the detector
        // resolved a distinct instance; fall back to `global_ci` for
        // legacy same-instance shapes.
        let rlc_g = prim.realloc_global_ci.unwrap_or(prim.global_ci);
        let rlc_expr = match &prim.realloc_export_name {
            Some(name) => format!(
                "_instances[{rlc_g}][{k}] || _instances[{rlc_g}].cabi_realloc || _instances[{rlc_g}].realloc"
                ,
                k = js_string(name)
            ),
            None => format!(
                "_instances[{rlc_g}].cabi_realloc || _instances[{rlc_g}].realloc"
            ),
        };
        writeln!(
            out,
            "    _scopeMem[{k}] = {expr};",
            k = js_string(&key),
            expr = mem_expr
        )?;
        writeln!(
            out,
            "    _scopeRealloc[{k}] = {expr};",
            k = js_string(&key),
            expr = rlc_expr
        )?;
    }
    Ok(())
}

/// Emit a `_scopeMem["root"]` / `_scopeRealloc["root"]` fallback that
/// aliases the module-scope `_memory` / `_realloc` globals. Consumed by
/// top-level export trampolines whose source scope is root — even if
/// root has no explicit canon-lift declaring memory, the module-scope
/// globals (populated by `detect_primary`) supply the fallback. Emit
/// AFTER `_memory` / `_realloc` are assigned.
fn emit_root_scope_alias(out: &mut String) -> Result<()> {
    writeln!(
        out,
        "    // Phase 2h — alias `_scopeMem[\"root\"]` to the module-scope \
         primary so top-level export trampolines can source from root."
    )?;
    writeln!(out, "    _scopeMem[\"root\"] = _memory;")?;
    writeln!(out, "    _scopeRealloc[\"root\"] = _realloc;")?;
    Ok(())
}

/// Gap C — emit each deferred start invocation as one awaited call
/// after every core-instance is materialised.
///
/// The list is populated by [`detect_deferred_starts`]. Two shapes:
///
/// - [`DeferredStart::ExportedFunc`] resolves to
///   `_instances[G][export_name]`. A missing entry (module doesn't
///   actually publish the export we expect) is treated as a no-op —
///   the detector's export scan and the emit-time slot are decoupled,
///   and defensive skip beats a hard trap on a shape mismatch.
/// - [`DeferredStart::ShimTarget`] resolves to
///   `_instances[G][arg_source_export]`. The shim's original
///   `WebAssembly.instantiate` call was skipped upstream (see
///   `detect_deferred_starts`'s `convert-to-from-exports` mutation);
///   this emits the callable invocation that would otherwise have
///   fired inside the instantiate's implicit `(start)` execution.
///
/// Under `--async-imports`, each callable is wrapped in
/// `WebAssembly.promising(...)` and awaited — the wrap requires a
/// `WebAssembly.Function` (which raw core exports are; JS closures
/// are not), and we assume that per the fixture shape. Without JSPI
/// the call is a plain synchronous invocation.
///
/// Emits nothing when `wiring.deferred_starts` is empty (the common
/// case for command-style adopts with no reactor entry points and no
/// wasm-component-ld shim).
fn emit_deferred_starts(ctx: &Ctx<'_>, wiring: &Wiring, out: &mut String) -> Result<()> {
    if wiring.deferred_starts.is_empty() {
        return Ok(());
    }
    let jspi = !ctx.options.async_imports.is_empty();
    writeln!(
        out,
        "    // Gap C — deferred start-function invocations. Fires \
         reactor/command entry points on each core instance whose \
         module declared one, and any wasm-component-ld start-shim's \
         resolved target function. Under JSPI each call is wrapped in \
         `WebAssembly.promising` so JSPI-suspending imports the \
         initializer transitively reaches have a boundary to yield to."
    )?;
    for start in &wiring.deferred_starts {
        let (global, export_name, comment) = match start {
            DeferredStart::ExportedFunc {
                global_ci_idx,
                export_name,
            } => (
                *global_ci_idx,
                (*export_name).to_string(),
                format!("core-instance {global_ci_idx} exports `{export_name}`"),
            ),
            DeferredStart::ShimTarget {
                arg_source_global_ci,
                arg_source_export,
            } => (
                *arg_source_global_ci,
                arg_source_export.clone(),
                format!(
                    "wasm-component-ld start-shim target: core-instance {arg_source_global_ci} export `{arg_source_export}`"
                ),
            ),
        };
        writeln!(out, "    // {comment}")?;
        writeln!(out, "    {{")?;
        writeln!(
            out,
            "        const _startFn = _instances[{global}] && _instances[{global}][{name_lit}];",
            name_lit = js_string(&export_name)
        )?;
        // Guard: some fixtures may have export-scan drift; skip a
        // missing function rather than throwing at instantiate time.
        writeln!(out, "        if (typeof _startFn === \"function\") {{")?;
        if jspi {
            writeln!(
                out,
                "            // Route through the `_invoke` runtime primitive so the \
                 selected suspension backend supplies the frame the initializer's \
                 transitive suspending imports can yield through. On JSPI hosts \
                 `_invoke` forwards to `WebAssembly.promising`; on non-JSPI hosts \
                 it returns the export unchanged (any actual suspending call the \
                 initializer reaches then throws via `_suspend`'s lazy-error path)."
            )?;
            writeln!(out, "            await _invoke(_startFn)();")?;
        } else {
            writeln!(out, "            _startFn();")?;
        }
        writeln!(out, "        }}")?;
        writeln!(out, "    }}")?;
    }
    Ok(())
}

/// Look up a WIT `Function` in the ctx's world by the qualified core
/// name emitted at a wac-plug boundary. Two shapes:
///   - `"ns#fname"`     — interface-scoped (e.g. `"wasi:io/poll@0.2.3#poll"`)
///   - `"fname"`        — freestanding
/// Returns `(&Function, ns_or_root, fname)` on hit; `None` on miss.
fn lookup_wit_func_by_boundary_name<'a>(
    ctx: &'a Ctx<'_>,
    name: &str,
) -> Option<(&'a wit_parser::Function, String, String)> {
    if let Some(hash) = name.find('#') {
        let ns = &name[..hash];
        let fname = &name[hash + 1..];
        // First pass — strict match on the full (versioned) namespace.
        for g in ctx.import_ifaces.iter().chain(ctx.export_ifaces.iter()) {
            if g.ns == ns {
                for (fn_name, f) in &g.funcs {
                    if fn_name == fname {
                        return Some((f, ns.to_string(), fname.to_string()));
                    }
                }
            }
        }
        // Phase 2i — second pass: allow the ns to differ by version
        // suffix (`wasi:cli/environment@0.2.3` vs `@0.2.0`). WASI 0.2's
        // ABI is stable across the 0.2.<N> track so a boundary sig
        // recovered under one version is safe to use under another.
        // Bare-namespace comparison strips everything from `@` onward.
        let ns_bare = ns.split('@').next().unwrap_or(ns);
        for g in ctx.import_ifaces.iter().chain(ctx.export_ifaces.iter()) {
            let g_bare = g.ns.split('@').next().unwrap_or(&g.ns);
            if g_bare == ns_bare {
                for (fn_name, f) in &g.funcs {
                    if fn_name == fname {
                        return Some((f, ns.to_string(), fname.to_string()));
                    }
                }
            }
        }
        None
    } else {
        for (fn_name, f) in ctx.import_funcs.iter().chain(ctx.export_funcs.iter()) {
            if fn_name == name {
                return Some((f, String::from("$root"), fn_name.clone()));
            }
        }
        None
    }
}

/// Classify a WIT type as scalar-only or non-scalar for the purpose of
/// cross-scope boundary trampoline emission. Scalar-only means the
/// canonical-ABI encoding uses no memory reads/writes at the call
/// boundary — a wasm→wasm pass-through matches ground truth (Phase 2g's
/// permissive shim suffices).
///
/// Non-scalar surface today: string, list<T>, record, tuple, variant,
/// option, result, flags (>32 bits), and resource handles.
fn is_non_scalar_wit_type(ctx: &Ctx<'_>, ty: &wit_parser::Type) -> bool {
    use wit_parser::{Type, TypeDefKind};
    match ty {
        Type::Bool
        | Type::S8
        | Type::S16
        | Type::S32
        | Type::S64
        | Type::U8
        | Type::U16
        | Type::U32
        | Type::U64
        | Type::F32
        | Type::F64
        | Type::Char => false,
        Type::String | Type::ErrorContext => true,
        Type::Id(id) => {
            let td = ctx.typedef(*id);
            match &td.kind {
                TypeDefKind::Record(_)
                | TypeDefKind::Tuple(_)
                | TypeDefKind::List(_)
                | TypeDefKind::Variant(_)
                | TypeDefKind::Option(_)
                | TypeDefKind::Result(_)
                | TypeDefKind::Flags(_)
                | TypeDefKind::Future(_)
                | TypeDefKind::Stream(_)
                | TypeDefKind::Handle(_) => true,
                TypeDefKind::Enum(_) => false,
                TypeDefKind::Type(inner) => is_non_scalar_wit_type(ctx, inner),
                TypeDefKind::Resource => true,
                _ => true,
            }
        }
    }
}

/// True if this WIT function needs memory-scope translation at a
/// cross-scope boundary (any string / list / record / handle in params
/// or the result triggers).
fn wit_func_needs_trampoline(ctx: &Ctx<'_>, f: &wit_parser::Function) -> bool {
    if f.params.iter().any(|p| is_non_scalar_wit_type(ctx, &p.ty)) {
        return true;
    }
    if let Some(ret) = &f.result {
        if is_non_scalar_wit_type(ctx, ret) {
            return true;
        }
    }
    false
}

/// Extract the `_instances[N]["name"]` shape from a resolved
/// JS expression. Returns `None` if the expression isn't the plain
/// alias form (e.g. it contains inline arithmetic or a `<h>` closure);
/// caller falls back to Phase 2g's permissive shim in that case.
fn extract_simple_alias_ref(expr: &str) -> Option<(u32, String)> {
    let trimmed = expr.trim();
    let rest = trimmed.strip_prefix("_instances[")?;
    let bracket_end = rest.find(']')?;
    let g: u32 = rest[..bracket_end].trim().parse().ok()?;
    let after = rest[bracket_end + 1..].trim_start();
    let name_start = after.strip_prefix("[\"")?;
    let name_end = name_start.find("\"]")?;
    let name = &name_start[..name_end];
    // Reject if there's trailing junk after the closing `"]` (means
    // the expression is more complex than a bare alias reference).
    let tail = &name_start[name_end + 2..];
    if !tail.trim().is_empty() {
        return None;
    }
    // The extracted name may contain simple-escaped chars; decode the
    // few common JSON-string escapes conservatively.
    let decoded = name
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
        .replace("\\n", "\n");
    Some((g, decoded))
}

/// Map a global core-instance index back to its scope path via the
/// wiring's `global_ci_idx` inverse.
fn scope_of_global_ci(wiring: &Wiring, global_ci: u32) -> Option<Vec<u32>> {
    for ((sp, _), g) in &wiring.global_ci_idx {
        if *g == global_ci {
            return Some(sp.clone());
        }
    }
    None
}

/// Emit a per-boundary cross-scope trampoline as an inline IIFE.
///
/// The trampoline captures source + destination memory and realloc
/// closures over `_scopeMem` / `_scopeRealloc`. At call time it:
///
/// 1. For each non-scalar arg: lifts the JS value out of source memory
///    using the source component's memory (the pointer/length pair
///    reaches source memory because the caller's canon-lower wrote it
///    there); lowers it into destination memory using the destination
///    component's realloc.
/// 2. Replaces the forwarded arg's ptr/length pair with the destination
///    ptr/length pair.
/// 3. Calls the target wasm-func with the translated arg list.
/// 4. For a non-scalar return: reads the callee's return-area pointer
///    (which points into destination memory), lifts to a JS value,
///    lowers into source memory using source realloc, and writes the
///    (new_ptr, new_len) pair at the caller-provided return-area pointer
///    the caller pre-allocated in source memory.
/// 5. Calls `cabi_post_<name>` on the destination side to release the
///    callee's allocation.
///
/// **Correctness discipline**: lift + lower use the SAME
/// canonical-ABI primitive (`_readString` / `_writeString`,
/// `_readList` / `_writeList`, `_readU32` / `_writeU32`). Hand-rolling
/// either side would be silent memory-corruption.
///
/// **Handle translation** (P2h.2): when the WIT type is a handle, the
/// trampoline uses `_translateHandle(srcScopeIdx, dstScopeIdx, handle,
/// borrowOverride)` to look up the source-scope table entry, mint a
/// fresh handle in the destination-scope table with the appropriate
/// own/borrow flag, and pass the destination-scope handle to the
/// callee.
///
/// **Scope of this implementation.** The emitter currently supports
/// scalar, string, list<u8|u16|u32|s8|s16|s32|u64|s64|f32|f64|char|bool>,
/// and single-handle argument/return types at the trampoline boundary.
/// Deeper aggregate types (record / tuple / variant / option / result
/// / nested list<record> / flags-word-count > 1) fall through to the
/// Phase 2g permissive shim with a fail-loud diagnostic comment so a
/// silent-corruption incident stands out in the transpiled output. That
/// covers the specific cross-scope patterns exercised by
/// `inflect.adopt.wasm`'s wac-plug boundaries; fixture-driven
/// extension for compound types is straightforward per-type work.
/// Emit a cross-scope trampoline driven by a wasmparser-extracted
/// `WitSig` (used when the WIT type is only recoverable via a nested
/// component's imports, not the world-level `ctx`).
///
/// Same shape as `emit_cross_scope_trampoline` but consumes a
/// simplified `WitSig` rather than a full `wit_parser::Function`.
/// Both share `emit_cross_scope_trampoline_body`.
fn emit_cross_scope_trampoline_from_sig(
    wiring: &Wiring,
    src_scope_path: &[u32],
    dst_scope_path: &[u32],
    dst_global_ci: u32,
    boundary_name: &str,
    sig: &WitSig,
    dst_rep_as_handle: bool,
) -> Result<String> {
    emit_cross_scope_trampoline_body(
        wiring,
        src_scope_path,
        dst_scope_path,
        dst_global_ci,
        boundary_name,
        &sig.params,
        sig.result.as_ref(),
        dst_rep_as_handle,
    )
}

fn emit_cross_scope_trampoline(
    ctx: &Ctx<'_>,
    wiring: &Wiring,
    src_scope_path: &[u32],
    dst_scope_path: &[u32],
    dst_global_ci: u32,
    boundary_name: &str,
    f: &wit_parser::Function,
) -> Result<String> {
    // Phase 2i — route the ctx-typed path through the ctx-aware body
    // that handles compound aggregates (record/tuple/variant/option/
    // result/list<compound>) via memory-parameterized flat lift/lower
    // helpers. The sig-typed path continues to use the WitPrimType-based
    // body (which degrades cleanly on compound types the extractor can't
    // recover).
    //
    // src_convention_js — true when the caller of this trampoline is
    // JS-side `emit_export_body` (its `contains_variant` heuristic
    // upgrades option/variant params to indirect passing, even below the
    // canonical MAX_FLAT_PARAMS threshold); false when the caller is a
    // wasm module that follows the strict canonical rule. The dst side
    // always uses the canonical rule since it targets a compiled wasm
    // function.
    let src_convention_js = src_scope_path.is_empty();
    emit_cross_scope_trampoline_body_ctx(
        ctx,
        wiring,
        src_scope_path,
        dst_scope_path,
        dst_global_ci,
        boundary_name,
        &f.params.iter().map(|p| p.ty).collect::<Vec<_>>(),
        f.result.as_ref(),
        src_convention_js,
    )
}

/// Convert a `wit_parser::Type` to the simplified `WitPrimType` used by
/// the trampoline body emitter. Compound aggregates collapse to
/// `Aggregate` (trampoline degrades with a fail-loud comment).
///
/// Phase 2h path — retained for the sig-typed body's WitPrimType
/// discipline (compound aggregates the extractor can't recover fall
/// through here). The ctx-typed trampoline path (`emit_cross_scope_trampoline`)
/// bypasses this and drives the memory-parameterized flat lift/lower
/// helpers directly for full compound support.
#[allow(dead_code)]
fn wit_ty_to_prim(ctx: &Ctx<'_>, ty: &wit_parser::Type) -> WitPrimType {
    use wit_parser::{Handle, Type, TypeDefKind};
    match ty {
        Type::Bool | Type::S8 | Type::U8 => WitPrimType::Scalar {
            slots: 1,
            byte_size: 1,
            byte_align: 1,
            float: false,
        },
        Type::S16 | Type::U16 => WitPrimType::Scalar {
            slots: 1,
            byte_size: 2,
            byte_align: 2,
            float: false,
        },
        Type::S32 | Type::U32 | Type::Char => WitPrimType::Scalar {
            slots: 1,
            byte_size: 4,
            byte_align: 4,
            float: false,
        },
        Type::F32 => WitPrimType::Scalar {
            slots: 1,
            byte_size: 4,
            byte_align: 4,
            float: true,
        },
        Type::S64 | Type::U64 => WitPrimType::Scalar {
            slots: 1,
            byte_size: 8,
            byte_align: 8,
            float: false,
        },
        Type::F64 => WitPrimType::Scalar {
            slots: 1,
            byte_size: 8,
            byte_align: 8,
            float: true,
        },
        Type::String => WitPrimType::String,
        // Phase C C6h — error-context reaches the factory's real
        // WitPrimType::ErrorContext arm on the sig-typed extractor
        // path so future<error-context> payloads emit _bridgeErrorContext
        // via copyCross instead of degrading to the no-op stub.
        Type::ErrorContext => WitPrimType::ErrorContext,
        Type::Id(id) => {
            let td = ctx.typedef(*id);
            match &td.kind {
                TypeDefKind::Type(inner) => wit_ty_to_prim(ctx, inner),
                TypeDefKind::List(inner) => {
                    // Phase C C6h-follow-2 — list<error-context> on the
                    // sig-typed extractor path. Precede the POD ListPod
                    // check so `is_non_scalar_wit_type(ErrorContext)`
                    // (transpile.rs:8414) doesn't force Aggregate.
                    if matches!(inner, wit_parser::Type::ErrorContext) {
                        return WitPrimType::ListOfErrorContext;
                    }
                    let esz = crate::emit::js::size_of(ctx, inner) as u32;
                    let eal = crate::emit::js::align_of(ctx, inner) as u32;
                    // Only treat as ListPod if inner is a scalar (no
                    // strings/lists/records inside).
                    if !is_non_scalar_wit_type(ctx, inner) && esz > 0 {
                        WitPrimType::ListPod {
                            elem_size: esz,
                            elem_align: eal.max(1),
                        }
                    } else {
                        WitPrimType::Aggregate
                    }
                }
                TypeDefKind::Handle(h) => {
                    let (borrow, rid) = match h {
                        Handle::Own(r) => (false, *r),
                        Handle::Borrow(r) => (true, *r),
                    };
                    // Compute scope index by imported-resource ordering.
                    let mut idx = 0u32;
                    for r in &ctx.resources {
                        if r.exported {
                            continue;
                        }
                        if r.type_id == rid {
                            return WitPrimType::Handle {
                                borrow,
                                resource_scope_idx: idx,
                            };
                        }
                        idx += 1;
                    }
                    WitPrimType::Handle {
                        borrow,
                        resource_scope_idx: 0,
                    }
                }
                TypeDefKind::Enum(e) => {
                    // Enum byte layout follows disc_bytes bucketing.
                    let n = e.cases.len();
                    let (bs, ba) = if n <= 1 {
                        (1u32, 1u32)
                    } else if n - 1 <= u8::MAX as usize {
                        (1, 1)
                    } else if n - 1 <= u16::MAX as usize {
                        (2, 2)
                    } else {
                        (4, 4)
                    };
                    WitPrimType::Scalar {
                        slots: 1,
                        byte_size: bs,
                        byte_align: ba,
                        float: false,
                    }
                }
                _ => WitPrimType::Aggregate,
            }
        }
    }
}

/// Shared body for both WIT-typed and sig-typed trampoline emitters.
/// Everything past this point operates purely on `WitPrimType`
/// primitives — no wit_parser or ctx dependency.
///
/// `dst_rep_as_handle` (Phase 2ℓ.12 V7): when true, `Handle` arg lifts
/// emit `_lookupRep(handle)` instead of `_translateHandle(...)` — the
/// destination module was compiled with wit-bindgen 0.36+ which treats
/// the incoming handle as the raw rep pointer. The scope is populated
/// by [`detect_rep_as_handle_scopes`] during wiring extraction.
/// Phase C C6f — resolve the source scope's primary global CI for use
/// in `_bridgeEndpoint(_schedulers, _instances[<src_g>], ...)` at the
/// cross-scope trampoline boundary. Mirrors the picking discipline of
/// `detect_scope_primaries` (canon-lift with explicit memory option →
/// first memory-alias entry → last real Instantiate) but for a single
/// scope; used by the Endpoint arg-position and return-position arms
/// of `emit_cross_scope_trampoline_body` / `_ctx`. Returns None only
/// for a pathological empty scope; callers fall back to global CI 0.
fn resolve_scope_primary_global_ci(wiring: &Wiring, scope_path: &[u32]) -> Option<u32> {
    let scope = wiring.scopes.get(scope_path)?;
    for cf in &scope.canon_functions {
        if let CanonFunctionWiring::Lift { options, .. } = cf {
            if options.is_gc_lane {
                // Signature returns Option<u32> (no error channel) — the
                // only correct posture when the caller assumes a linear-
                // memory primary is to fail LOUD. Callers of this
                // resolver run in the cross-scope trampoline routing
                // path; silently falling back would silently mis-lower a
                // Gc-flagged component into the linear-memory lane. See
                // batch 61 Phase B (docs/design-async-phase-c-gc-canon-
                // option-consumer.md §6).
                panic!(
                    "Gc canonical-option (WASM GC-aware ABI variant) is \
                     not implemented in this transpiler. This is the \
                     fail-loud refusal landed by batch 61 Phase B. \
                     Consumer dimension (capture) is complete; lowering \
                     dimension (Phase D — parallel GC-aware ABI lane in \
                     src/marshal.rs) is externally blocked on upstream \
                     wasmtime CM+GC lowering. See \
                     docs/design-async-phase-c-gc-canon-option-consumer.md §7."
                );
            }
            if let Some(mem_idx) = options.memory_core_index {
                if let Some(CoreMemoryProv::Alias { instance_index, .. }) =
                    scope.core_memory_provenance.get(mem_idx as usize)
                {
                    if let Ok(g) = wiring.global_ci(scope_path, *instance_index) {
                        return Some(g);
                    }
                }
            }
        }
    }
    for prov in &scope.core_memory_provenance {
        if let CoreMemoryProv::Alias { instance_index, .. } = prov {
            if let Ok(g) = wiring.global_ci(scope_path, *instance_index) {
                return Some(g);
            }
        }
    }
    for local_idx in (0..scope.core_instances.len()).rev() {
        if let Some(CoreInstanceWiring::Instantiate { .. }) = scope.core_instances.get(local_idx) {
            if let Ok(g) = wiring.global_ci(scope_path, local_idx as u32) {
                return Some(g);
            }
        }
    }
    None
}

fn emit_cross_scope_trampoline_body(
    wiring: &Wiring,
    src_scope_path: &[u32],
    dst_scope_path: &[u32],
    dst_global_ci: u32,
    boundary_name: &str,
    params: &[WitPrimType],
    result: Option<&WitPrimType>,
    dst_rep_as_handle: bool,
) -> Result<String> {
    let src_key = scope_key_str(src_scope_path);
    let dst_key = scope_key_str(dst_scope_path);

    // Indirect return: any non-scalar return triggers canon-lift's
    // "return a pointer + caller supplies return-area" pattern.
    // Phase 2j: RecordPod is also always indirect-return (multi-slot
    // flat encoding, canon-lift returns a pointer into dst memory).
    // Phase 2ℓ.6: Variant (result/option/variant with resolved layout)
    // is likewise indirect-return.
    let indirect_return = matches!(
        result,
        Some(WitPrimType::String)
            | Some(WitPrimType::ListPod { .. })
            | Some(WitPrimType::RecordPod { .. })
            | Some(WitPrimType::ListOfHandleStringTuple { .. })
            | Some(WitPrimType::ListOfString)
            | Some(WitPrimType::ListOfStringStringTuple)
            | Some(WitPrimType::Variant { .. })
            | Some(WitPrimType::RecordAggregate { .. })
            | Some(WitPrimType::Flags { .. })
            | Some(WitPrimType::ResultListErr { .. })
            | Some(WitPrimType::Aggregate)
    );
    // Note: WitPrimType::Enum is INTENTIONALLY excluded — canonical ABI
    // flattens a bare enum return to a single i32 slot returned by value
    // (not via indirect return-area). The direct-return path below
    // handles it as scalar pass-through.

    // Build per-arg lift/lower stanzas from `WitPrimType` primitives.
    let mut lift_lower_stmts = String::new();
    let mut translated_arg_names: Vec<String> = Vec::new();
    let mut src_cursor: usize = 0;

    for (idx, prim) in params.iter().enumerate() {
        match prim {
            WitPrimType::Scalar { slots, .. } => {
                for i in 0..*slots {
                    translated_arg_names.push(format!("_a{}", src_cursor + i as usize));
                }
                src_cursor += *slots as usize;
            }
            WitPrimType::Enum { .. } => {
                // Phase 2ℓ.9 — enum ARG. Canonical flat encoding: a
                // single i32 slot carrying the discriminant. Pass-
                // through the raw slot — the callee is compiled from
                // WIT so its own dispatch will trap on out-of-range
                // values via the same fail-loud mechanism used for the
                // scalar-enum-return case. Silent-corruption discipline
                // is enforced at RETURN position (see the direct-return
                // arm below and the Variant/RecordAggregate/Flags arms
                // above), not at ARG position — arg-side guarding
                // creates a boundary-per-boundary tax with no gain when
                // the callee already refuses invalid discriminants.
                translated_arg_names.push(format!("_a{}", src_cursor));
                src_cursor += 1;
            }
            WitPrimType::ErrorContext => {
                // Phase C C6h — error-context ARG. Canonical flat
                // encoding: a single i32 slot carrying the handle
                // number. The unified module-scope `_errCtxTable`
                // (batch 20 dual-table-migration; folded the previous
                // JS_P3_WAITABLES `_errCtxRefcountTable`) is shared
                // across memories, so a bare arg-position handle is
                // valid on both sides without re-mint or bridge.
                // Cross-scope refcount discipline for future/stream
                // ENDPOINT payloads is handled by `_bridgeErrorContext`
                // at rendezvous time (see the Endpoint arm below and
                // §2 of the C6h design doc); direct arg-position
                // pass-through never duplicates the handle across
                // scopes, so no bump is needed here.
                translated_arg_names.push(format!("_a{}", src_cursor));
                src_cursor += 1;
            }
            WitPrimType::String => {
                let ptr_name = format!("_a{}", src_cursor);
                let len_name = format!("_a{}", src_cursor + 1);
                let js_val = format!("_p{idx}");
                let dst_ptr = format!("_dstStr{idx}");
                writeln!(
                    &mut lift_lower_stmts,
                    "        const {js_val} = _readString(srcMem, {ptr_name}, {len_name});",
                )?;
                writeln!(
                    &mut lift_lower_stmts,
                    "        const {dst_ptr} = _writeString(dstMem, dstRealloc, {js_val});",
                )?;
                translated_arg_names.push(format!("{dst_ptr}[0]"));
                translated_arg_names.push(format!("{dst_ptr}[1]"));
                src_cursor += 2;
            }
            WitPrimType::ListPod {
                elem_size,
                elem_align,
            } => {
                let ptr_name = format!("_a{}", src_cursor);
                let len_name = format!("_a{}", src_cursor + 1);
                let bytes_var = format!("_bytes{idx}");
                let dst_ptr = format!("_dstList{idx}");
                writeln!(
                    &mut lift_lower_stmts,
                    "        const {bytes_var} = (({len_name}) | 0) * {elem_size};",
                )?;
                writeln!(
                    &mut lift_lower_stmts,
                    "        const {dst_ptr} = ({bytes_var} === 0) ? 0 : dstRealloc(0, 0, {elem_align}, {bytes_var});",
                )?;
                writeln!(
                    &mut lift_lower_stmts,
                    "        _copyBytes(srcMem, {ptr_name}, dstMem, {dst_ptr}, {bytes_var});",
                )?;
                translated_arg_names.push(dst_ptr);
                translated_arg_names.push(format!("({len_name}) | 0"));
                src_cursor += 2;
            }
            WitPrimType::Handle {
                borrow,
                resource_scope_idx,
            } => {
                let handle_slot = format!("_a{}", src_cursor);
                let dst_handle = format!("_dstH{idx}");
                if dst_rep_as_handle {
                    // Phase 2ℓ.12 (V7) — destination scope's core
                    // module was compiled with wit-bindgen 0.36+ which
                    // uses the *rep-as-handle* convention for exported
                    // resources: the module dereferences the incoming
                    // handle directly as `*mut _XRep<T>`. Reverse the
                    // JS-side `_rscTableCreateOwn` slot allocation to
                    // recover the raw rep pointer; hand THAT to the
                    // callee, not a re-minted slot handle.
                    //
                    // `borrow` is unused on this path — under
                    // rep-as-handle the callee's method dispatch
                    // computes borrow/own via wit-bindgen's compiled
                    // return-shape (own methods trigger the runtime's
                    // `[resource-drop]` on return; borrow methods
                    // don't); the rep pointer itself is
                    // borrow-agnostic.
                    let _ = borrow;
                    let _ = resource_scope_idx;
                    writeln!(
                        &mut lift_lower_stmts,
                        "        const {dst_handle} = _lookupRep({handle_slot});"
                    )?;
                } else {
                    let borrow_override = if *borrow { "true" } else { "false" };
                    writeln!(
                        &mut lift_lower_stmts,
                        "        const {dst_handle} = _translateHandle({idx}, {idx}, {handle_slot}, {borrow});",
                        idx = resource_scope_idx,
                        borrow = borrow_override,
                    )?;
                }
                translated_arg_names.push(dst_handle);
                src_cursor += 1;
            }
            WitPrimType::RecordPod {
                size,
                align,
                flat_slots,
            } => {
                // Phase 2j — compound POD record. Two sub-cases per
                // the canonical ABI (`MAX_FLAT_PARAMS == 16`):
                //   - flat_slots <= 16 → passed FLAT (per-field slot
                //     count) on both sides; each src slot passes
                //     through verbatim to dst.
                //   - flat_slots > 16 → passed INDIRECT (one pointer);
                //     we read `size` bytes from src at that pointer,
                //     allocate a fresh `size`/`align`-aligned region
                //     in dst, memcpy, and pass the dst pointer.
                if *flat_slots <= 16 {
                    for i in 0..*flat_slots {
                        translated_arg_names.push(format!("_a{}", src_cursor + i as usize));
                    }
                    src_cursor += *flat_slots as usize;
                } else {
                    let src_ptr_name = format!("_a{}", src_cursor);
                    let dst_ptr = format!("_dstRec{idx}");
                    writeln!(
                        &mut lift_lower_stmts,
                        "        const {dst_ptr} = dstRealloc(0, 0, {align}, {size});"
                    )?;
                    writeln!(
                        &mut lift_lower_stmts,
                        "        _copyBytes(srcMem, {src_ptr_name}, dstMem, {dst_ptr}, {size});"
                    )?;
                    translated_arg_names.push(dst_ptr);
                    src_cursor += 1;
                }
            }
            WitPrimType::ListOfHandleStringTuple { .. }
            | WitPrimType::ListOfString
            | WitPrimType::ListOfStringStringTuple => {
                // Phase 2ℓ.5 — these list shapes only need proper
                // marshaling in return position; arg-position use is
                // rare (only wasi:cli/exit#exit takes a scalar so
                // args-side of these compound shapes doesn't fire in
                // practice for the adopt lane). Pass through as a
                // single raw slot and rely on callers to only use
                // these shapes as returns.
                writeln!(
                    &mut lift_lower_stmts,
                    "        // WARNING: cross-scope arg #{idx} of Phase-2ℓ.5 list shape \
                     falls through as a single raw slot (arg-position path unsupported)."
                )?;
                translated_arg_names.push(format!("_a{}", src_cursor));
                src_cursor += 1;
            }
            WitPrimType::ListOfErrorContext => {
                // Phase C C6h-follow-2 — arg-position list<error-context>
                // is not on the fixture 51 shape (endpoint-payload return
                // only); pass through as a single raw slot with a
                // diagnostic warning. Mirrors the ListOfString /
                // ListOfHandleStringTuple / ListOfStringStringTuple
                // arg-position fall-through above.
                writeln!(
                    &mut lift_lower_stmts,
                    "        // WARNING: cross-scope arg #{idx} of list<error-context> \
                     falls through as a single raw slot (arg-position path unsupported \
                     — return-position via endpoint payload is the load-bearing use)."
                )?;
                translated_arg_names.push(format!("_a{}", src_cursor));
                src_cursor += 1;
            }
            WitPrimType::Variant { .. } => {
                // Phase 2ℓ.6 — variant-shape ARG. The bench-observed
                // Gap D pattern is variant-as-RETURN (descriptor.get-
                // type). Variants as ARGS are rare enough at wac-plug
                // boundaries that we fall through as a single raw
                // slot (indirect arg pointer) and rely on callers to
                // only exercise the shape as a return.
                writeln!(
                    &mut lift_lower_stmts,
                    "        // WARNING: cross-scope arg #{idx} of Phase-2ℓ.6 variant shape \
                     falls through as a single raw slot (arg-position path unsupported)."
                )?;
                translated_arg_names.push(format!("_a{}", src_cursor));
                src_cursor += 1;
            }
            WitPrimType::RecordAggregate { size, align } => {
                // Phase 2ℓ.7 — record-with-non-POD-fields ARG. Same
                // rationale as the Variant arg fall-through: the
                // observed trap origin is RETURN-position
                // (descriptor.stat). Arg-position use of an aggregate
                // record IS however marshaling-safe when the record
                // carries no strings/lists (which is guaranteed here —
                // field_layout would have returned None otherwise). So
                // emit a proper indirect-arg copy: alloc `size` bytes
                // in dst, memcpy from src, pass the dst pointer.
                let src_ptr_name = format!("_a{}", src_cursor);
                let dst_ptr = format!("_dstRecAgg{idx}");
                writeln!(
                    &mut lift_lower_stmts,
                    "        // Phase 2ℓ.7 record-aggregate arg — indirect-copy {size} bytes across memory scopes."
                )?;
                writeln!(
                    &mut lift_lower_stmts,
                    "        const {dst_ptr} = dstRealloc(0, 0, {align}, {size});"
                )?;
                writeln!(
                    &mut lift_lower_stmts,
                    "        _copyBytes(srcMem, {src_ptr_name}, dstMem, {dst_ptr}, {size});"
                )?;
                translated_arg_names.push(dst_ptr);
                src_cursor += 1;
            }
            WitPrimType::Flags { .. } => {
                // Phase 2ℓ.7 — flags ARG. Canonical ABI: flags flatten
                // to `ceil(num_flags / 32)` core i32 slots — for
                // ≤32 flags that's one i32 slot passing through
                // verbatim. Pass through as a single raw slot; adopt
                // lane's observed flags args (o-flags/d-flags at
                // filesystem/types#open-at) all fit within 32 flags.
                translated_arg_names.push(format!("_a{}", src_cursor));
                src_cursor += 1;
            }
            WitPrimType::ResultListErr { .. } => {
                // Phase 2ℓ.12 (V8) — arg-position ResultListErr is
                // vanishingly rare (result types are typically
                // returns, not args). Fall through to the aggregate
                // warning: the caller passes a single indirect-arg
                // pointer, and any live consumer would need a
                // dedicated arg-position marshaler.
                writeln!(
                    &mut lift_lower_stmts,
                    "        // WARNING: cross-scope arg #{idx} of Phase-2ℓ.12 ResultListErr \
                     shape falls through as a single raw slot (arg-position path unsupported \
                     — return-position is the load-bearing use)."
                )?;
                translated_arg_names.push(format!("_a{}", src_cursor));
                src_cursor += 1;
            }
            WitPrimType::Aggregate => {
                writeln!(
                    &mut lift_lower_stmts,
                    "        // WARNING: cross-scope arg #{idx} of unsupported aggregate \
                     WIT type falls through as a single raw slot. Silent-corruption risk \
                     for embedded strings/lists. Phase 2h extension needed.",
                )?;
                translated_arg_names.push(format!("_a{}", src_cursor));
                src_cursor += 1;
            }
            WitPrimType::Endpoint { side, payload_prim } => {
                // Phase C C6f — future/stream endpoint at a cross-scope
                // boundary. Mint a peer pair on dst via
                // `_bridgeEndpoint(...)` and hand the dst-scope handle
                // to the callee; the runtime body handles the same-
                // scheduler case correctly (mints a fresh peer pair —
                // wasteful but sound). See
                // docs/design-async-phase-c6f-multi-instance-fixture45.md
                // §Deliverable 3 + §Deviation §4.
                let handle_slot = format!("_a{}", src_cursor);
                let dst_handle = format!("_dstEp{idx}");
                let src_g = resolve_scope_primary_global_ci(wiring, src_scope_path).unwrap_or(0);
                let elem_desc = element_descriptor_pair_for_prim(payload_prim.as_ref());
                let side_lit = side.side_literal();
                writeln!(
                    &mut lift_lower_stmts,
                    "        const {dst_handle} = _bridgeEndpoint(_schedulers, \
                     _instances[{src_g}], {handle_slot}, _schedulers, \
                     _instances[{dst_g}], {side_lit_lit}, {elem_desc});",
                    src_g = src_g,
                    dst_g = dst_global_ci,
                    side_lit_lit = js_string(side_lit),
                )?;
                translated_arg_names.push(dst_handle);
                src_cursor += 1;
            }
        }
    }

    // The trailing arg — if the caller lowered with a return-area
    // pointer — occupies one extra src slot. Two conventions in play:
    //   * INNER trampoline (wasm caller via canon-lower): the caller
    //     wasm appends a return-area pointer to the flat args per the
    //     canonical ABI; the trampoline writes results into that
    //     caller-supplied buffer.
    //   * OUTER trampoline (JS caller from the top-level export
    //     wrapper): follows the guest-allocates convention — the
    //     trampoline allocates its own src-side buffer via
    //     `srcRealloc` and returns the pointer as the function's
    //     return value. Matches wit-component's convention for
    //     direct top-level exports, so `emit_export_body_wrapped`
    //     can use one code path for both direct exports and
    //     trampolined ones.
    // `src_scope_path.is_empty()` = OUTER trampoline (root scope);
    // `!empty` = INNER trampoline (some other scope's wasm is the caller).
    let mut src_ret_area_name: Option<String> = None;
    let outer_trampoline = src_scope_path.is_empty();
    if indirect_return {
        if outer_trampoline {
            src_ret_area_name = Some("_srcRetPtr".to_string());
        } else {
            src_ret_area_name = Some(format!("_a{}", src_cursor));
            src_cursor += 1;
        }
    }
    // Phase C C8-runtime-fixup-6 — canon lower(async) callee return-area
    // slot. When an async-lifted callee (Endpoint return) is invoked
    // from wasm via canon-lower(async), the caller's core signature is
    // `(...params_flat, i32 retPtr) -> (result i32 packedSubtaskStatus)`.
    // Reserve the extra src slot so `outer_params` includes it and the
    // Endpoint return arm below can write the bridged handle to
    // `srcMem[retPtr]`. Only applies when the trampoline is wasm-imported
    // (`!src_scope_path.is_empty()`); OUTER trampolines exposed to JS
    // (root scope, called from `_scheduler.callAsyncExport(..., [], ...)`)
    // never receive a retPtr and stay on the "return bridged handle as
    // JS value" shape — see design §7 BRANCH-B for defect #9 followup.
    let mut endpoint_ret_ptr_name: Option<String> = None;
    let canon_lower_async_endpoint =
        !src_scope_path.is_empty() && matches!(result, Some(WitPrimType::Endpoint { .. }));
    if canon_lower_async_endpoint && src_ret_area_name.is_none() {
        endpoint_ret_ptr_name = Some(format!("_a{}", src_cursor));
        src_cursor += 1;
    }
    let total_src_slots = src_cursor;

    // Determine the outer function signature — the trampoline is
    // installed as a wasm→wasm import, so its parameter count matches
    // the caller's core signature (params + optional return-area ptr).
    // Node/V8 tolerates named vs `...args` at the JS boundary.
    let outer_params: Vec<String> = (0..total_src_slots).map(|i| format!("_a{i}")).collect();

    // Return-lift+lower + cabi_post release.
    let mut return_stmts = String::new();
    match result {
        Some(prim) => {
            if indirect_return {
                let ret_ptr = "_dstRetPtr";
                writeln!(
                    &mut return_stmts,
                    "        const {ret_ptr} = _target({});",
                    translated_arg_names.join(", ")
                )?;
                let src_ret_area = src_ret_area_name.as_deref().unwrap_or("0");
                // OUTER trampolines (guest-allocates) need a src-side ret
                // buffer up front — the arms below write results into it
                // via the `{src_ret_area}` interpolation, and the
                // trailing `return _srcRetPtr;` hands the pointer back to
                // the JS export wrapper, which then optional-chains a
                // `cabi_post_<name>` release. INNER trampolines skip this
                // because the caller wasm supplies the buffer via canon-
                // lower's extra flat slot.
                if outer_trampoline {
                    let (ret_size, ret_align) = outer_ret_area_layout(prim);
                    writeln!(
                        &mut return_stmts,
                        "        const _srcRetPtr = srcRealloc(0, 0, {ret_align}, {ret_size});"
                    )?;
                }
                match prim {
                    WitPrimType::String => {
                        writeln!(
                            &mut return_stmts,
                            "        // Lift returned string from dst, lower into src, patch caller ret-area."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        {{ const _p = _readU32(dstMem, {ret_ptr}); \
                             const _l = _readU32(dstMem, ({ret_ptr}) + 4); \
                             const _s = _readString(dstMem, _p, _l); \
                             const _sw = _writeString(srcMem, srcRealloc, _s); \
                             _writeU32(srcMem, {src_ret_area}, _sw[0]); \
                             _writeU32(srcMem, ({src_ret_area}) + 4, _sw[1]); }}",
                        )?;
                    }
                    WitPrimType::ListPod {
                        elem_size,
                        elem_align,
                    } => {
                        writeln!(
                            &mut return_stmts,
                            "        // Lift returned list from dst, copy bytes into src-realloced region, patch caller ret-area."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        {{ const _p = _readU32(dstMem, {ret_ptr}); \
                             const _l = _readU32(dstMem, ({ret_ptr}) + 4); \
                             const _bytes = (_l | 0) * {esz}; \
                             const _dp = (_bytes === 0) ? 0 : srcRealloc(0, 0, {ealign}, _bytes); \
                             _copyBytes(dstMem, _p, srcMem, _dp, _bytes); \
                             _writeU32(srcMem, {src_ret_area}, _dp); \
                             _writeU32(srcMem, ({src_ret_area}) + 4, _l); }}",
                            esz = elem_size,
                            ealign = elem_align,
                        )?;
                    }
                    WitPrimType::RecordPod { size, .. } => {
                        // Phase 2j — compound POD record return. The
                        // canonical-ABI encoding is `size` contiguous
                        // bytes at `ret_ptr`; copy verbatim into the
                        // caller's return area.
                        writeln!(
                            &mut return_stmts,
                            "        // Phase 2j compound POD record return — bytes-exact memcpy of {size} bytes."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        _copyBytes(dstMem, {ret_ptr}, srcMem, {src_ret_area}, {size});"
                        )?;
                    }
                    WitPrimType::ListOfString => {
                        // Phase 2ℓ.5 — list<string> return: 8-byte
                        // list header at ret_ptr; `len` × 8-byte
                        // (ptr, len) records at `base`.
                        writeln!(
                            &mut return_stmts,
                            "        // Phase 2ℓ.5 list<string> — per-element string-copy across memory scopes."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        {{ const _p = _readU32(dstMem, {ret_ptr}); \
                             const _l = _readU32(dstMem, ({ret_ptr}) + 4); \
                             const _elemBytes = (_l | 0) * 8; \
                             const _dp = (_elemBytes === 0) ? 0 : srcRealloc(0, 0, 4, _elemBytes); \
                             for (let _i = 0; _i < (_l | 0); _i++) {{ \
                               const _srcElem = _p + _i * 8; \
                               const _dstElem = _dp + _i * 8; \
                               const _sPtr = _readU32(dstMem, _srcElem); \
                               const _sLen = _readU32(dstMem, _srcElem + 4); \
                               const _dsp = (_sLen | 0) === 0 ? 0 : srcRealloc(0, 0, 1, _sLen); \
                               if ((_sLen | 0) > 0) _copyBytes(dstMem, _sPtr, srcMem, _dsp, _sLen); \
                               _writeU32(srcMem, _dstElem, _dsp); \
                               _writeU32(srcMem, _dstElem + 4, _sLen); \
                             }} \
                             _writeU32(srcMem, {src_ret_area}, _dp); \
                             _writeU32(srcMem, ({src_ret_area}) + 4, _l); }}",
                        )?;
                    }
                    WitPrimType::ListOfStringStringTuple => {
                        // Phase 2ℓ.5 — list<tuple<string, string>>
                        // return: 8-byte list header; `len` × 16-byte
                        // (k_ptr, k_len, v_ptr, v_len) records.
                        writeln!(
                            &mut return_stmts,
                            "        // Phase 2ℓ.5 list<tuple<string, string>> — per-element pair-of-strings copy."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        {{ const _p = _readU32(dstMem, {ret_ptr}); \
                             const _l = _readU32(dstMem, ({ret_ptr}) + 4); \
                             const _elemBytes = (_l | 0) * 16; \
                             const _dp = (_elemBytes === 0) ? 0 : srcRealloc(0, 0, 4, _elemBytes); \
                             for (let _i = 0; _i < (_l | 0); _i++) {{ \
                               const _srcElem = _p + _i * 16; \
                               const _dstElem = _dp + _i * 16; \
                               const _kPtr = _readU32(dstMem, _srcElem); \
                               const _kLen = _readU32(dstMem, _srcElem + 4); \
                               const _vPtr = _readU32(dstMem, _srcElem + 8); \
                               const _vLen = _readU32(dstMem, _srcElem + 12); \
                               const _dkp = (_kLen | 0) === 0 ? 0 : srcRealloc(0, 0, 1, _kLen); \
                               if ((_kLen | 0) > 0) _copyBytes(dstMem, _kPtr, srcMem, _dkp, _kLen); \
                               const _dvp = (_vLen | 0) === 0 ? 0 : srcRealloc(0, 0, 1, _vLen); \
                               if ((_vLen | 0) > 0) _copyBytes(dstMem, _vPtr, srcMem, _dvp, _vLen); \
                               _writeU32(srcMem, _dstElem, _dkp); \
                               _writeU32(srcMem, _dstElem + 4, _kLen); \
                               _writeU32(srcMem, _dstElem + 8, _dvp); \
                               _writeU32(srcMem, _dstElem + 12, _vLen); \
                             }} \
                             _writeU32(srcMem, {src_ret_area}, _dp); \
                             _writeU32(srcMem, ({src_ret_area}) + 4, _l); }}",
                        )?;
                    }
                    WitPrimType::ListOfHandleStringTuple {
                        handle_borrow,
                        handle_resource_scope_idx,
                        handle_first,
                    } => {
                        // Phase C C6m — invoke the C6l-widened
                        // `_copyListOfHandleStringTuple` helper (10-arg
                        // surface). Prior to C6m this arm inlined a
                        // per-element pointer-copy loop equivalent to the
                        // pre-C6k 6-arg helper contract — it wrote the
                        // handle bytes through unchanged with no
                        // `_translateHandle` invocation. The pump-path
                        // emit site (`element_descriptor_pair_for_prim`
                        // at src/emit/transpile.rs:6616) tracked C6j/C6k/
                        // C6l widenings but this second site drifted
                        // silently because no fixture routed a direct
                        // (non-future-wrapped) `list<tuple<own<T>,
                        // string>>` return through the sig-typed cross-
                        // scope trampoline. Trailing `undefined,
                        // undefined` for srcScopeIdx/dstScopeIdx keeps
                        // C6l's Option B pass-through dormant; the
                        // helper's `?? handleScopeIdx` fallback restores
                        // the emit-baked scope index at runtime. Under
                        // wac-plug shared-table this short-circuits via
                        // `_translateHandle`'s fallback scan
                        // (marshal.rs:445), preserving handle identity;
                        // under a genuine cross-scope re-mint it
                        // allocates a fresh dst-scope slot. See
                        // docs/design-async-phase-c6m-sig-typed-
                        // trampoline-list-arm.md §Q2.
                        writeln!(
                            &mut return_stmts,
                            "        _copyListOfHandleStringTuple(dstMem, {ret_ptr}, srcMem, {src_ret_area}, srcRealloc, {handle_first}, {handle_borrow}, {handle_resource_scope_idx}, undefined, undefined);"
                        )?;
                    }
                    WitPrimType::Variant {
                        size,
                        align: _,
                        disc_size,
                        num_cases,
                    } => {
                        // Phase 2ℓ.6 — variant-shape return with
                        // resolved canonical-ABI byte layout. Emit
                        // an EXACT-size memcpy plus a discriminant
                        // guard: read `disc_size` bytes of disc from
                        // dstMem[ret_ptr]; if it's out of range for
                        // the declared arm count, throw fail-loud
                        // rather than silently propagate a wire
                        // corruption downstream (wit-bindgen's Rust
                        // dispatch panics on invalid discriminants;
                        // catching it here isolates the trap to the
                        // transpile boundary).
                        //
                        // Historic Aggregate fallback copied 8 bytes
                        // regardless of the actual return-area size,
                        // clobbering adjacent bytes in the caller's
                        // realloc window whenever the true size was
                        // smaller. Exact-size memcpy closes that.
                        let disc_read = match disc_size {
                            1 => "_readU8",
                            2 => "_readU16",
                            _ => "_readU32",
                        };
                        writeln!(
                            &mut return_stmts,
                            "        // Phase 2ℓ.6 variant-shape return — exact-size ({size}-byte) \
                             memcpy with discriminant guard ({disc_size}-byte disc, {num_cases} valid cases)."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        {{ const _disc = {disc_read}(dstMem, {ret_ptr}); \
                             if ((_disc | 0) < 0 || (_disc | 0) >= {num_cases}) {{ \
                               throw new Error(\"cross-scope variant discriminant \" + _disc + \
                               \" out of range [0, {num_cases}) at {boundary_name}\"); }} \
                             _copyBytes(dstMem, {ret_ptr}, srcMem, {src_ret_area}, {size}); }}"
                        )?;
                    }
                    WitPrimType::RecordAggregate { size, .. } => {
                        // Phase 2ℓ.7 — record-with-non-POD-fields
                        // return. `field_layout` established that every
                        // field's layout is memcpy-safe (no strings, no
                        // lists — only POD scalars, option-of-record,
                        // nested variant, enum, flags). Exact-size
                        // memcpy of `size` bytes replaces the historic
                        // 8-byte Aggregate over-write.
                        //
                        // Covers `descriptor-stat` (96 bytes on wasm32)
                        // in `result<descriptor-stat, error-code>` — the
                        // p1 adapter's pre-`fs-open` trap origin per
                        // Phase 2ℓ.6 landing doc §4.
                        writeln!(
                            &mut return_stmts,
                            "        // Phase 2ℓ.7 record-aggregate return — exact-size ({size}-byte) memcpy of non-POD record with memcpy-safe fields."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        _copyBytes(dstMem, {ret_ptr}, srcMem, {src_ret_area}, {size});"
                        )?;
                    }
                    WitPrimType::Flags { size, .. } => {
                        // Phase 2ℓ.7 — flags return. Canonical byte
                        // layout (1 / 2 / 4 / N*4) already computed via
                        // `flags_size_align`. Exact-size memcpy
                        // replaces the historic 8-byte Aggregate over-
                        // write. Covers `descriptor-flags` (7 flags →
                        // 1 byte) inside `result<descriptor-flags,
                        // error-code>` after the outer result's variant
                        // path unwraps the payload.
                        writeln!(
                            &mut return_stmts,
                            "        // Phase 2ℓ.7 flags return — exact-size ({size}-byte) memcpy of flags bitmask."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        _copyBytes(dstMem, {ret_ptr}, srcMem, {src_ret_area}, {size});"
                        )?;
                    }
                    WitPrimType::ResultListErr {
                        elem_size,
                        elem_align,
                        err_size,
                        err_align: _,
                        size,
                        align: _,
                        disc_size,
                        payload_off,
                    } => {
                        // Phase 2ℓ.12 (V8) — `result<list<POD>, E>`
                        // return. The Ok arm's list payload lives in
                        // dstMem (the callee's realloc); pointer-
                        // preserving memcpy would leave the caller
                        // reading dst-memory offsets as src-memory
                        // addresses (silent corruption; p1-adapter's
                        // `assert_eq!(data.as_ptr(), ptr)` fires).
                        //
                        // Emit a disc-based dispatch:
                        //   * Ok  (disc=0): read (ptr, len) from
                        //     `dstMem[ret_ptr + payload_off]`, alloc
                        //     len*elem_size bytes in srcMem via
                        //     srcRealloc, copyBytes across memories,
                        //     write (disc=0, new_ptr, len) at
                        //     src_ret_area.
                        //   * Err (disc=1): memcpy `size` bytes (the
                        //     full variant) — the err arm's payload
                        //     resolves via `arm_layout` so it's
                        //     memcpy-safe.
                        //
                        // Silent-corruption guard: if srcRealloc
                        // returns 0 for a non-empty list (allocation
                        // failed), fail loud — writing a null ptr
                        // paired with a >0 len would trap in the
                        // caller with unrelated stack context.
                        let disc_read = match disc_size {
                            1 => "_readU8",
                            2 => "_readU16",
                            _ => "_readU32",
                        };
                        let disc_write = match disc_size {
                            1 => "_writeU8",
                            2 => "_writeU16",
                            _ => "_writeU32",
                        };
                        writeln!(
                            &mut return_stmts,
                            "        // Phase 2ℓ.12 (V8) result<list<POD>, E> — disc-based dispatch (Ok: cross-memory list copy via srcRealloc; Err: exact-size {size}-byte memcpy)."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        {{ const _disc = {disc_read}(dstMem, {ret_ptr}); \
                             if ((_disc | 0) === 0) {{ \
                               const _lp = _readU32(dstMem, ({ret_ptr}) + {payload_off}); \
                               const _ll = _readU32(dstMem, ({ret_ptr}) + {payload_off} + 4); \
                               const _bytes = (_ll | 0) * {elem_size}; \
                               const _dp = (_bytes === 0) ? 0 : srcRealloc(0, 0, {elem_align}, _bytes); \
                               if (_bytes > 0 && _dp === 0) {{ throw new Error(\"cross-scope list realloc returned 0 for {bytes_desc}-byte list at {boundary_name}\"); }} \
                               if (_bytes > 0) _copyBytes(dstMem, _lp, srcMem, _dp, _bytes); \
                               {disc_write}(srcMem, {src_ret_area}, 0); \
                               _writeU32(srcMem, ({src_ret_area}) + {payload_off}, _dp); \
                               _writeU32(srcMem, ({src_ret_area}) + {payload_off} + 4, _ll); \
                             }} else if ((_disc | 0) === 1) {{ \
                               _copyBytes(dstMem, {ret_ptr}, srcMem, {src_ret_area}, {size}); \
                             }} else {{ \
                               throw new Error(\"cross-scope result discriminant \" + _disc + \" out of range [0, 2) at {boundary_name}\"); \
                             }} }}",
                            bytes_desc = "_bytes",
                        )?;
                        let _ = err_size;
                    }
                    WitPrimType::ListOfErrorContext => {
                        // Phase C C6h-follow-2 — direct-return
                        // list<error-context>. Fixture 51 routes the
                        // payload via `WitPrimType::Endpoint` (not
                        // direct return), so this arm is defensive
                        // symmetry: delegate to the shared runtime
                        // helper so a future direct-return caller can't
                        // drift from the elemDesc pump path. The
                        // helper's own body enforces the per-element
                        // refcount discipline.
                        writeln!(
                            &mut return_stmts,
                            "        // Phase C C6h-follow-2 list<error-context> — per-element refcount-safe copy via _copyListOfErrorContext."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        _copyListOfErrorContext(dstMem, {ret_ptr}, srcMem, {src_ret_area}, srcRealloc);"
                        )?;
                    }
                    WitPrimType::Aggregate => {
                        // Phase 2ℓ.5 — narrowed to 8 bytes (down from
                        // the historic 16). The canonical shape of a
                        // sig-extractor-degraded aggregate return at a
                        // wac-plug boundary is either a list header
                        // (ptr+len = 8) or a small variant
                        // (1-byte disc + payload up to ~4 bytes,
                        // padded to align 4 → 8 bytes for
                        // `result<enum, enum>` and similar). Over-
                        // copying past the actual return-area (16 was
                        // the previous default) clobbers adjacent
                        // records in the caller's return-area alloc
                        // window and manifests downstream as
                        // wit-bindgen `invalid enum discriminant`
                        // panics under `Descriptors::new`. Since 8
                        // covers every observed adopt-lane shape,
                        // narrowing the default eliminates the
                        // silent clobber. Aggregates that legitimately
                        // need >8 bytes still fall through here with
                        // silent truncation — those callers should
                        // fixture-drive a dedicated WitPrimType
                        // variant.
                        writeln!(
                            &mut return_stmts,
                            "        // WARNING: return type of aggregate WIT type falls \
                             through as narrowed 8-byte memcpy — covers list-header /  \
                             result<enum,enum> shapes; larger aggregates need dedicated \
                             extractor coverage (Phase 2h extension)."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        _copyBytes(dstMem, {ret_ptr}, srcMem, {src_ret_area}, 8);"
                        )?;
                    }
                    _ => {
                        writeln!(
                            &mut return_stmts,
                            "        // Unexpected indirect return shape; degrade to raw 8-byte memcpy."
                        )?;
                        writeln!(
                            &mut return_stmts,
                            "        _copyBytes(dstMem, {ret_ptr}, srcMem, {src_ret_area}, 8);"
                        )?;
                    }
                }
                writeln!(
                    &mut return_stmts,
                    "        if (_cabiPost) _cabiPost({ret_ptr});"
                )?;
                // Guest-allocates convention for OUTER trampolines — hand
                // the src-side pointer back so the JS export wrapper can
                // lift and (optional-chain) release it via
                // `cabi_post_<name>`. INNER trampolines wrote into the
                // caller wasm's supplied ret area and return nothing.
                if outer_trampoline {
                    writeln!(&mut return_stmts, "        return _srcRetPtr;")?;
                }
            } else {
                match prim {
                    WitPrimType::Endpoint { side, payload_prim } => {
                        // Phase C C6f — future/stream endpoint RETURN
                        // at a cross-scope boundary. `_target(...)` on
                        // dst returns a handle in dst-scope numbering
                        // (populated synchronously by fixup-5's
                        // `_invokeAsSubtaskReadingReturn` reading the
                        // callee's `[task-return]`-captured values).
                        //
                        // Phase C C8-runtime-fixup-6 — split by caller
                        // shape. When the caller is wasm via canon
                        // lower(async) (INNER trampoline), the core sig
                        // is `(...args, i32 retPtr) -> (i32 packedStatus)`:
                        // bridge the handle to src-scope numbering,
                        // write it into `srcMem[retPtr]`, and return `0`
                        // (packedStatus for a synchronously-returned
                        // callee). When the caller is JS via
                        // `callAsyncExport` (OUTER trampoline, root
                        // scope), no retPtr exists — return the bridged
                        // handle as the JS value (unchanged pre-fixup-6
                        // shape; defect #9 followup at fixup-7 if this
                        // path is symptomatically broken after INNER
                        // lands). See design docs/design-async-phase-
                        // c8-runtime-fixup-6.md §2, §7 BRANCH-B.
                        let src_g =
                            resolve_scope_primary_global_ci(wiring, src_scope_path).unwrap_or(0);
                        let elem_desc = element_descriptor_pair_for_prim(payload_prim.as_ref());
                        let side_lit = side.side_literal();
                        writeln!(
                            &mut return_stmts,
                            "        const _retH = _target({});",
                            translated_arg_names.join(", ")
                        )?;
                        if let Some(ret_ptr) = &endpoint_ret_ptr_name {
                            writeln!(
                                &mut return_stmts,
                                "        const _bridged = _bridgeEndpoint(_schedulers, \
                                 _instances[{dst_g}], _retH, _schedulers, \
                                 _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                                dst_g = dst_global_ci,
                                src_g = src_g,
                                side_lit_lit = js_string(side_lit),
                            )?;
                            writeln!(
                                &mut return_stmts,
                                "        _writeU32(srcMem, {ret_ptr}, _bridged);"
                            )?;
                            writeln!(&mut return_stmts, "        return 0;")?;
                        } else {
                            // Phase C C8-runtime-fixup-7 — OUTER trampoline
                            // (root scope, sig-form path). Defense-in-depth
                            // symmetric branch to the ctx-form OUTER fix at
                            // Touch-point B. In the current call graph
                            // `emit_cross_scope_trampoline_from_sig` is only
                            // reached from `emit_cross_scope_func_ref` at
                            // src/emit/transpile.rs:5028 with a non-empty
                            // `current_scope`, so `src_scope_path.is_empty()`
                            // is unreachable via sig-form at the time of this
                            // arc. The branch is kept shape-parallel with
                            // ctx-form so future call-graph additions that
                            // route JS-caller boundaries through sig-form
                            // stay sound. See design docs/design-async-phase-
                            // c8-runtime-fixup-7.md §1 + §7 BRANCH-B for the
                            // OUTER contract rationale.
                            // Phase C C8-runtime-fixup-8 piggyback E —
                            // dead-else elision. The sig-form Endpoint
                            // arm has two branches: `canon_lower_async_endpoint`
                            // (INNER, above) and `src_scope_path.is_empty()`
                            // (OUTER, below). Since `canon_lower_async_endpoint`
                            // reduces to `!src_scope_path.is_empty() && Endpoint`
                            // and we ARE inside the Endpoint branch, the two
                            // guards are exhaustive — the pre-fixup-7
                            // `else { return _bridgeEndpoint(...) }` arm is
                            // unreachable. Replaced with an emit-time
                            // `unreachable!(...)` to enforce the invariant
                            // at codegen rather than at runtime.
                            if src_scope_path.is_empty() {
                                writeln!(
                                    &mut return_stmts,
                                    "        const _bridged = _bridgeEndpoint(_schedulers, \
                                     _instances[{dst_g}], _retH, _schedulers, \
                                     _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                                    dst_g = dst_global_ci,
                                    src_g = src_g,
                                    side_lit_lit = js_string(side_lit),
                                )?;
                                writeln!(
                                    &mut return_stmts,
                                    "        (_lookupScheduler(_schedulers, _instances[{src_g}]) ?? _scheduler).taskReturn(_bridged);",
                                    src_g = src_g,
                                )?;
                                writeln!(&mut return_stmts, "        return 0;")?;
                            } else {
                                unreachable!(
                                    "sig-form Endpoint arm: canon_lower_async_endpoint || src_scope_path.is_empty() \
                                     are exhaustive under Endpoint context — the trailing else is dead post-fixup-7"
                                );
                            }
                        }
                    }
                    _ => {
                        // Direct scalar return (or handle — pass through
                        // the translated slot).
                        writeln!(
                            &mut return_stmts,
                            "        return _target({});",
                            translated_arg_names.join(", ")
                        )?;
                    }
                }
            }
        }
        None => {
            writeln!(
                &mut return_stmts,
                "        _target({});",
                translated_arg_names.join(", ")
            )?;
        }
    }

    // Assemble the trampoline as a plain function expression. All
    // registry lookups (`_scopeMem`, `_scopeRealloc`, `_instances[]`)
    // happen at CALL time, not construction time — the from-exports
    // bag containing this trampoline is built during core-instance
    // emission, which runs BEFORE the scope-primary registry is
    // populated. Deferring the lookups to call time makes construction
    // order irrelevant.
    let mut out = String::new();
    // For OUTER indirect-return trampolines (guest-allocates convention),
    // install a paired `cabi_post_<name>` shim on the root instance's
    // exports so the outer JS export wrapper's optional-chained release
    // frees the src-side buffer we allocate inside the trampoline. Wrap
    // the trampoline function expression in a parenthesised comma so the
    // side-effect assignment happens once at load time, then the function
    // value flows out to `_instance.exports[NAME] = ...`.
    let install_cabi_post_shim = outer_trampoline
        && indirect_return
        && result
            .as_ref()
            .map(|p| !matches!(p, WitPrimType::Endpoint { .. }))
            .unwrap_or(false);
    if install_cabi_post_shim {
        let (ret_size, ret_align) = outer_ret_area_layout(result.as_ref().unwrap());
        write!(
            &mut out,
            "(_instance.exports[{k}] = (ptr) => {{ _scopeRealloc[{sk}](ptr, {ret_size}, {ret_align}, 0); }}, ",
            k = js_string(&format!("cabi_post_{boundary_name}")),
            sk = js_string(&src_key),
        )?;
    }
    writeln!(&mut out, "(function({}) {{", outer_params.join(", "))?;
    writeln!(
        &mut out,
        "        // Phase 2h cross-scope trampoline: {src_key} -> {dst_key} :: {boundary_name}"
    )?;
    writeln!(
        &mut out,
        "        const srcMem = _scopeMem[{}];",
        js_string(&src_key)
    )?;
    writeln!(
        &mut out,
        "        const srcRealloc = _scopeRealloc[{}];",
        js_string(&src_key)
    )?;
    writeln!(
        &mut out,
        "        const dstMem = _scopeMem[{}];",
        js_string(&dst_key)
    )?;
    writeln!(
        &mut out,
        "        const dstRealloc = _scopeRealloc[{}];",
        js_string(&dst_key)
    )?;
    // Phase C C8-runtime-fixup-4 — wrap `_target(...)` in a per-invocation
    // subtask when the callee is async-lifted (Endpoint return).
    let callee_is_async_lifted = matches!(result, Some(WitPrimType::Endpoint { .. }));
    write_cross_scope_target_binding(
        &mut out,
        dst_global_ci,
        boundary_name,
        callee_is_async_lifted,
    )?;
    writeln!(
        &mut out,
        "        const _cabiPost = _instances[{g}][{k}];",
        g = dst_global_ci,
        k = js_string(&format!("cabi_post_{boundary_name}"))
    )?;
    out.push_str(&lift_lower_stmts);
    out.push_str(&return_stmts);
    write!(&mut out, "    }})")?;
    if install_cabi_post_shim {
        write!(&mut out, ")")?;
    }
    Ok(out)
}

/// Phase C C8-runtime-fixup-4 — shared emitter for the `_target` binding
/// inside cross-scope trampoline bodies. Two arms:
///   - async-lifted callee (return is future<T>/stream<T> Endpoint): wraps
///     `_target(...)` in `_dstSch._invokeAsSubtask(...)` so the callee's
///     synchronous `[task-return]` retires a fresh subtask, not the outer
///     `callAsyncExport`-owned ambient (defect #6, §3).
///   - sync callee: emits the bare alias — byte-identical to pre-fixup-4.
fn write_cross_scope_target_binding(
    out: &mut String,
    dst_global_ci: u32,
    boundary_name: &str,
    callee_is_async_lifted: bool,
) -> Result<()> {
    if callee_is_async_lifted {
        // Phase C C8-runtime-fixup-5 — swap _invokeAsSubtask (fixup-4;
        // returns fn()'s core wasm return) for _invokeAsSubtaskReadingReturn
        // (fixup-5; returns the callee's task-returned endpoint handle).
        // Async-lifted callees deliver future/stream handles via canon
        // task.return, not via the core wasm return slot. See
        // docs/design-async-phase-c8-runtime-fixup-5.md §3 for defect #7.
        writeln!(
            out,
            "        const _rawTarget = _instances[{g}][{k}];\n\
             \x20       const _dstSch = _lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler;\n\
             \x20       const _target = (...__a) => _dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a));",
            g = dst_global_ci,
            k = js_string(boundary_name)
        )?;
    } else {
        writeln!(
            out,
            "        const _target = _instances[{g}][{k}];",
            g = dst_global_ci,
            k = js_string(boundary_name)
        )?;
    }
    Ok(())
}

/// Phase 2i — ctx-aware trampoline body that walks canonical-ABI-flat
/// slots for every WIT type (including compound aggregates).
///
/// # Correctness discipline
///
/// For each parameter:
/// 1. Read the flat slots from `srcMem` using `lift_flat_expr_mem` —
///    produces a JS value that mirrors the original component-level type.
/// 2. Lower the JS value into `dstMem` flat args using
///    `emit_flat_lower_mem` — writes owning allocations (strings, lists,
///    variant/option payload arrays) through `dstRealloc`.
/// 3. Advance the src cursor by `flat_slots(ctx, ty)`.
///
/// For a non-scalar return (`flat_slots > 1` or list/string/handle/etc):
/// canon-lift returns a pointer into dst memory. We allocate a return
/// area in dst before calling, lift the compound value from
/// `dstMem[_dstRetPtr]` via `_lift_<slug>`, then lower into src at
/// `_a<last>` via `_lower_<slug>`. For scalar direct returns, the value
/// comes back as `_target(...)`.
///
/// This is the trampoline formulation that unblocks compound-record and
/// variant-typed cross-scope boundaries. Same-primitive-on-both-sides
/// discipline is preserved: every lift uses `lift_flat_expr_mem` /
/// `lift_expr_at`, every lower uses `emit_flat_lower_mem` /
/// `lower_stmt_at`. No hand-rolled marshaling.
/// Phase C C6f — try to recover an `(EndpointSide, payload WitPrimType)`
/// pair from a `wit_parser::Type`. Returns None for anything that is not
/// a `future<T>` / `stream<T>`. The payload prim is a `Scalar { .. }` for
/// primitive payloads (which the elemDesc factory can dispatch on) and
/// falls back to `Aggregate` for compound payloads (no-op stub — C6g
/// arc). Used by `emit_cross_scope_trampoline_body_ctx`'s Endpoint arm
/// mirror to detect Future/Stream cross-scope boundaries on the ctx path
/// (per §Deviation §6 — keeps `_body` and `_body_ctx` aligned so a
/// wac-plug adopt lane carrying a future<T> handle gets the same bridge
/// treatment as the sig-typed path used by fixture 45).
fn try_endpoint_from_wit_type(
    ctx: &Ctx<'_>,
    ty: &wit_parser::Type,
) -> Option<(EndpointSide, WitPrimType)> {
    use wit_parser::{Type, TypeDefKind};
    let id = match ty {
        Type::Id(id) => *id,
        _ => return None,
    };
    let td = ctx.typedef(id);
    let (is_stream, inner) = match &td.kind {
        TypeDefKind::Future(inner) => (false, inner.as_ref()),
        TypeDefKind::Stream(inner) => (true, inner.as_ref()),
        TypeDefKind::Type(inner) => return try_endpoint_from_wit_type(ctx, inner),
        _ => return None,
    };
    let payload = match inner {
        Some(inner_ty) => {
            // Phase C C6g fixup — the design's §Q3 assumed fixture 45/46's
            // trampoline flowed through `emit_cross_scope_trampoline_body`
            // (sig-typed) and picked up an aggregate `WitPrimType::RecordPod`
            // directly from the walker's DefinedMap. Instrumentation showed
            // both fixtures actually route through the ctx path via
            // `emit_cross_scope_func_ref`'s world-level lookup, so we must
            // recover the payload shape from `wit_parser::Type` here. Scalar
            // recovery via `wit_prim_scalar_from_type`; if that falls back to
            // Aggregate, try POD-aggregate recovery so record/tuple/variant/
            // flags/enum payloads reach the C6g factory arms rather than the
            // no-op stub.
            let scalar = wit_prim_scalar_from_type(inner_ty);
            if matches!(scalar, WitPrimType::Aggregate) {
                // Phase C C6k — recognize `list<tuple<own<T>|borrow<T>, string>>`
                // and `list<tuple<string, own<T>|borrow<T>>>` at the ctx-typed
                // trampoline site so future/stream endpoints carrying handle-
                // string tuples reach the widened
                // `WitPrimType::ListOfHandleStringTuple` factory arm (Steps
                // 1+2). Without this, `try_endpoint_from_wit_type` would
                // return Aggregate and the elemDesc factory arm would emit
                // the no-op stub — bypassing the handle-translation path
                // fixture 49 is authored to lock. Falls back to the C6g
                // POD-aggregate check when the tuple shape doesn't match.
                wit_prim_list_error_context_from_type(ctx, inner_ty)
                    .or_else(|| wit_prim_list_handle_string_tuple_from_type(ctx, inner_ty))
                    .or_else(|| wit_prim_pod_aggregate_from_type(ctx, inner_ty))
                    .unwrap_or(WitPrimType::Aggregate)
            } else {
                scalar
            }
        }
        None => WitPrimType::Aggregate,
    };
    let side = if is_stream {
        EndpointSide::StreamReadable
    } else {
        EndpointSide::FutureReadable
    };
    Some((side, payload))
}

/// Phase C C6h-follow-2 — ctx-path recognizer for `list<error-context>`
/// at the future/stream endpoint payload site. Returns
/// `Some(WitPrimType::ListOfErrorContext)` when the shape matches;
/// `None` otherwise (caller falls through to
/// `wit_prim_list_handle_string_tuple_from_type` /
/// `wit_prim_pod_aggregate_from_type`). See
/// docs/design-async-phase-c6h-follow-2-list-error-context.md §4.
fn wit_prim_list_error_context_from_type(
    ctx: &Ctx<'_>,
    ty: &wit_parser::Type,
) -> Option<WitPrimType> {
    use wit_parser::{Type, TypeDefKind};
    let id = match ty {
        Type::Id(id) => *id,
        _ => return None,
    };
    let td = ctx.typedef(id);
    let inner = match &td.kind {
        TypeDefKind::List(inner) => inner,
        TypeDefKind::Type(alias_inner) => {
            return wit_prim_list_error_context_from_type(ctx, alias_inner);
        }
        _ => return None,
    };
    if matches!(inner, Type::ErrorContext) {
        Some(WitPrimType::ListOfErrorContext)
    } else {
        None
    }
}

/// Phase C C6k — ctx-path recognizer for `list<tuple<own<T>|borrow<T>, string>>`
/// / `list<tuple<string, own<T>|borrow<T>>>` shapes at the future/stream
/// endpoint payload site. Returns
/// `WitPrimType::ListOfHandleStringTuple { handle_borrow,
/// handle_resource_scope_idx, handle_first }` when the shape matches;
/// `None` otherwise (caller falls through to `wit_prim_pod_aggregate_from_type`).
///
/// The resource-scope-idx is computed from ctx.resources' imported-resource
/// ordering (same discipline as `wit_ty_to_prim`'s `TypeDefKind::Handle`
/// arm at src/emit/transpile.rs:8556-8572). This value is baked into the
/// emit factory arm's `_copyListOfHandleStringTuple(..., handleBorrow,
/// handleScopeIdx)` call so the runtime `_translateHandle` invocation
/// short-circuits under the wac-plug shared-table lane.
fn wit_prim_list_handle_string_tuple_from_type(
    ctx: &Ctx<'_>,
    ty: &wit_parser::Type,
) -> Option<WitPrimType> {
    use wit_parser::{Handle, Type, TypeDefKind};
    let id = match ty {
        Type::Id(id) => *id,
        _ => return None,
    };
    let td = ctx.typedef(id);
    let inner = match &td.kind {
        TypeDefKind::List(inner) => inner,
        TypeDefKind::Type(alias_inner) => {
            return wit_prim_list_handle_string_tuple_from_type(ctx, alias_inner);
        }
        _ => return None,
    };
    let inner_id = match inner {
        Type::Id(id) => *id,
        _ => return None,
    };
    let inner_td = ctx.typedef(inner_id);
    let tuple = match &inner_td.kind {
        TypeDefKind::Tuple(t) => t,
        _ => return None,
    };
    if tuple.types.len() != 2 {
        return None;
    }
    // Classify each tuple field as Handle / String / other.
    let classify = |field_ty: &Type| -> Option<Result<(bool, u32), ()>> {
        match field_ty {
            Type::String => Some(Err(())),
            Type::Id(fid) => {
                let ftd = ctx.typedef(*fid);
                if let TypeDefKind::Handle(h) = &ftd.kind {
                    let (borrow, rid) = match h {
                        Handle::Own(r) => (false, *r),
                        Handle::Borrow(r) => (true, *r),
                    };
                    // Compute resource_scope_idx by imported-resource
                    // ordering (mirrors wit_ty_to_prim's Handle arm).
                    let mut idx = 0u32;
                    for r in &ctx.resources {
                        if r.exported {
                            continue;
                        }
                        if r.type_id == rid {
                            return Some(Ok((borrow, idx)));
                        }
                        idx += 1;
                    }
                    Some(Ok((borrow, 0)))
                } else if let TypeDefKind::Type(Type::String) = &ftd.kind {
                    Some(Err(()))
                } else {
                    None
                }
            }
            _ => None,
        }
    };
    let a = classify(&tuple.types[0])?;
    let b = classify(&tuple.types[1])?;
    match (a, b) {
        (Ok((borrow, scope_idx)), Err(())) => Some(WitPrimType::ListOfHandleStringTuple {
            handle_borrow: borrow,
            handle_resource_scope_idx: scope_idx,
            handle_first: true,
        }),
        (Err(()), Ok((borrow, scope_idx))) => Some(WitPrimType::ListOfHandleStringTuple {
            handle_borrow: borrow,
            handle_resource_scope_idx: scope_idx,
            handle_first: false,
        }),
        _ => None,
    }
}

/// Phase C C6f — best-effort scalar-shape recovery for a `wit_parser::Type`
/// used as a future/stream payload on the ctx-typed trampoline path.
/// Returns a `WitPrimType::Scalar { .. }` for primitive numeric/char/bool
/// types (where the elemDesc factory has a real copy/serialize closure)
/// and `Aggregate` otherwise (no-op stub — C6g).
fn wit_prim_scalar_from_type(ty: &wit_parser::Type) -> WitPrimType {
    use wit_parser::Type;
    match ty {
        Type::Bool | Type::S8 | Type::U8 => WitPrimType::Scalar {
            slots: 1,
            byte_size: 1,
            byte_align: 1,
            float: false,
        },
        Type::S16 | Type::U16 => WitPrimType::Scalar {
            slots: 1,
            byte_size: 2,
            byte_align: 2,
            float: false,
        },
        Type::S32 | Type::U32 | Type::Char => WitPrimType::Scalar {
            slots: 1,
            byte_size: 4,
            byte_align: 4,
            float: false,
        },
        Type::F32 => WitPrimType::Scalar {
            slots: 1,
            byte_size: 4,
            byte_align: 4,
            float: true,
        },
        Type::S64 | Type::U64 => WitPrimType::Scalar {
            slots: 1,
            byte_size: 8,
            byte_align: 8,
            float: false,
        },
        Type::F64 => WitPrimType::Scalar {
            slots: 1,
            byte_size: 8,
            byte_align: 8,
            float: true,
        },
        // Phase C C6j — Type::String no longer degrades to Aggregate on
        // the ctx-typed path. The factory's C6j String arm emits a real
        // _copyString via copyCross so future<string> / stream<string>
        // payloads cross the memory boundary correctly.
        Type::String => WitPrimType::String,
        // Phase C C6h — error-context reaches the factory's real
        // WitPrimType::ErrorContext arm on the ctx path so
        // future<error-context> / stream<error-context> payloads emit
        // _bridgeErrorContext via copyCross instead of degrading to
        // the no-op stub.
        Type::ErrorContext => WitPrimType::ErrorContext,
        _ => WitPrimType::Aggregate,
    }
}

/// Phase C C6g fixup — recursive POD check for `wit_parser::Type`.
/// Returns `true` iff every byte of the type's canonical-ABI representation
/// is a scalar (no pointer chased through String, List, Handle, Stream,
/// Future, Resource, ErrorContext). Used by
/// `wit_prim_pod_aggregate_from_type` to reject payloads whose bytes cannot
/// be memcpy'd without visiting a nested realloc — those need the C6j
/// elemDesc contract widening.
fn is_pod_type(ctx: &Ctx<'_>, ty: &wit_parser::Type) -> bool {
    use wit_parser::{Type, TypeDefKind};
    match ty {
        Type::Bool
        | Type::S8
        | Type::U8
        | Type::S16
        | Type::U16
        | Type::S32
        | Type::U32
        | Type::Char
        | Type::F32
        | Type::S64
        | Type::U64
        | Type::F64 => true,
        Type::String | Type::ErrorContext => false,
        Type::Id(id) => {
            let td = ctx.typedef(*id);
            match &td.kind {
                TypeDefKind::Type(inner) => is_pod_type(ctx, inner),
                TypeDefKind::Record(r) => r.fields.iter().all(|f| is_pod_type(ctx, &f.ty)),
                TypeDefKind::Tuple(t) => t.types.iter().all(|ft| is_pod_type(ctx, ft)),
                TypeDefKind::Variant(v) => v
                    .cases
                    .iter()
                    .all(|c| c.ty.as_ref().map_or(true, |pt| is_pod_type(ctx, pt))),
                TypeDefKind::Flags(_) | TypeDefKind::Enum(_) => true,
                TypeDefKind::Option(inner) => is_pod_type(ctx, inner),
                TypeDefKind::Result(r) => {
                    r.ok.as_ref().map_or(true, |o| is_pod_type(ctx, o))
                        && r.err.as_ref().map_or(true, |e| is_pod_type(ctx, e))
                }
                // List/Handle/Future/Stream/Resource/etc. — pointer-carrying
                // or resource-typed — reject conservatively (C6j scope).
                _ => false,
            }
        }
    }
}

/// Phase C C6g fixup — ctx-path recognizer for POD aggregate payloads
/// carried by `future<T>` / `stream<T>` at the trampoline body site. Only
/// recognizes structurally-POD shapes (record/tuple/variant/flags/enum/
/// option/result over POD children) whose bytes can be memcpy'd without
/// visiting nested pointers. Returns `None` for anything carrying a pointer
/// (String, List, Handle, ErrorContext) — those need the C6j elemDesc
/// contract widening (see design §Follow-up). Returns a `WitPrimType::
/// RecordPod { size, align, flat_slots }` regardless of the underlying WIT
/// shape (RecordPod / RecordAggregate / Variant / Flags / Enum all dispatch
/// to the same `_copyBytes(m, src, m, dst, {size})` factory arm — the
/// distinction between them matters at the walker for lift/lower but not
/// at the elemDesc factory, which observes only `{ size, align, flat_slots }`).
fn wit_prim_pod_aggregate_from_type(ctx: &Ctx<'_>, ty: &wit_parser::Type) -> Option<WitPrimType> {
    use wit_parser::{Type, TypeDefKind};
    let id = match ty {
        Type::Id(id) => *id,
        _ => return None,
    };
    let td = ctx.typedef(id);
    // Traverse type-aliases before the POD-check so a `type MyRec = record`
    // reaches the record's kind.
    if let TypeDefKind::Type(inner) = &td.kind {
        return wit_prim_pod_aggregate_from_type(ctx, inner);
    }
    // Whitelist POD-shape kinds; every carried type must recursively be POD.
    let ok = match &td.kind {
        TypeDefKind::Record(r) => r.fields.iter().all(|f| is_pod_type(ctx, &f.ty)),
        TypeDefKind::Tuple(t) => t.types.iter().all(|ft| is_pod_type(ctx, ft)),
        TypeDefKind::Variant(v) => v
            .cases
            .iter()
            .all(|c| c.ty.as_ref().map_or(true, |pt| is_pod_type(ctx, pt))),
        TypeDefKind::Flags(_) | TypeDefKind::Enum(_) => true,
        TypeDefKind::Option(inner) => is_pod_type(ctx, inner),
        TypeDefKind::Result(r) => {
            r.ok.as_ref().map_or(true, |o| is_pod_type(ctx, o))
                && r.err.as_ref().map_or(true, |e| is_pod_type(ctx, e))
        }
        _ => false,
    };
    if !ok {
        return None;
    }
    let size = crate::emit::js::size_of(ctx, ty);
    let align = crate::emit::js::align_of(ctx, ty);
    let flat_slots = crate::emit::js::flat_slots(ctx, ty);
    Some(WitPrimType::RecordPod {
        size: size as u32,
        align: align as u32,
        flat_slots: flat_slots as u32,
    })
}

fn emit_cross_scope_trampoline_body_ctx(
    ctx: &Ctx<'_>,
    wiring: &Wiring,
    src_scope_path: &[u32],
    dst_scope_path: &[u32],
    dst_global_ci: u32,
    boundary_name: &str,
    param_tys: &[wit_parser::Type],
    result_ty: Option<&wit_parser::Type>,
    src_convention_js: bool,
) -> Result<String> {
    use crate::emit::js;

    let src_key = scope_key_str(src_scope_path);
    let dst_key = scope_key_str(dst_scope_path);

    // Compute return flat-slots to decide direct vs indirect.
    let ret_flat = result_ty.map(|t| js::flat_slots(ctx, t)).unwrap_or(0);
    let indirect_return = ret_flat > 1
        || matches!(
            result_ty,
            Some(wit_parser::Type::String) | Some(wit_parser::Type::ErrorContext)
        )
        || result_ty
            .map(|t| is_indirect_return_type(ctx, t))
            .unwrap_or(false);

    // Walk src cursor + build lift-then-lower per param.
    //
    // Per canonical ABI (mirrored in `emit_export_body` in js.rs), a
    // param is passed INDIRECT (as a single pointer to memory) when
    // either:
    //   - its flat slot count > MAX_FLAT_PARAMS (16), or
    //   - the type contains a variant/option/result somewhere.
    // Otherwise the param is FLAT-passed, occupying `flat_slots` src
    // slots.
    //
    // The trampoline must handle both — the caller-side (src) and
    // callee-side (dst) both use the SAME rule for the same WIT type,
    // so a flat param stays flat and an indirect param stays indirect.
    // The trampoline just lifts + lowers through memory:
    //   - flat: consume `flat_slots` src slots via `lift_flat_expr_mem`,
    //     lower via `emit_flat_lower_mem`.
    //   - indirect: consume 1 src slot (a pointer), lift the compound
    //     from `srcMem[ptr]` via `_lift_<slug>`, allocate a fresh region
    //     in dstMem and lower via `_lower_<slug>`, pass the dst pointer.
    let mut prelude = String::new();
    let mut translated_arg_exprs: Vec<String> = Vec::new();
    let mut fresh: usize = 0;
    let mut src_cursor: usize = 0;

    for (i, ty) in param_tys.iter().enumerate() {
        // Phase C C6f — Endpoint interception (mirrors _body's arg
        // Endpoint arm per §Deviation §6). future<T>/stream<T> handles
        // cross scopes via `_bridgeEndpoint(...)` — bypass the flat
        // lift/lower pipeline which would treat them as opaque i32s.
        if let Some((side, payload_prim)) = try_endpoint_from_wit_type(ctx, ty) {
            let handle_slot = format!("_a[{}]", src_cursor);
            let dst_handle = format!("_dstEp{i}");
            let src_g = resolve_scope_primary_global_ci(wiring, src_scope_path).unwrap_or(0);
            let elem_desc = element_descriptor_pair_for_prim(&payload_prim);
            let side_lit = side.side_literal();
            writeln!(
                &mut prelude,
                "        const {dst_handle} = _bridgeEndpoint(_schedulers, \
                 _instances[{src_g}], {handle_slot}, _schedulers, \
                 _instances[{dst_g}], {side_lit_lit}, {elem_desc});",
                src_g = src_g,
                dst_g = dst_global_ci,
                side_lit_lit = js_string(side_lit),
            )?;
            translated_arg_exprs.push(dst_handle);
            src_cursor += 1;
            continue;
        }
        let slots = js::flat_slots(ctx, ty);
        // Src side follows the strict canonical rule (slots > 16 → indirect).
        //
        // Historical note: the `src_convention_js && contains_variant`
        // override here was intended to match an older
        // `emit_export_body` lowering that upgraded any variant-
        // containing arg to indirect. That upgrade was simplified back
        // to `slots <= 16 ? flat : indirect` in `js.rs::emit_export_body_
        // wrapped`, so the override here produced a calling-convention
        // mismatch for small flat-passable variants like `option<u32>`:
        // the outer JS wrapper would lower flat (consuming 2 slots for
        // option<u32>'s disc+val) while this trampoline would read a
        // single pointer at `_a[0]` and interpret `_a[1]` as the next
        // arg. That's the trap-origin for `round_trip_cross_scope_
        // variant_boundary` (classify(10, 5) returning
        // {tag:'medium',val:10} instead of {tag:'small',val:5}).
        let src_indirect = slots > 16;
        let _ = src_convention_js;
        // Dst side always uses the strict canonical rule (compiled wasm
        // target follows canonical ABI, no extra heuristics).
        let dst_indirect = slots > 16;

        // Step 1: LIFT the value from src into a JS-shaped var.
        let js_var = format!("_v{i}");
        if src_indirect {
            let src_ptr = format!("_a[{}]", src_cursor);
            let lift_e = js::lift_expr_at(ctx, ty, "srcMem", &src_ptr);
            writeln!(&mut prelude, "        const {js_var} = {lift_e};")?;
            src_cursor += 1;
        } else {
            let (js_val_expr, used) = js::lift_flat_expr_mem(ctx, ty, "_a", src_cursor, "srcMem");
            debug_assert_eq!(used, slots, "lift_flat_expr_mem slot count mismatch");
            writeln!(&mut prelude, "        const {js_var} = {js_val_expr};")?;
            src_cursor += slots;
        }

        // Step 2: LOWER the JS var into dst — either flat args or a
        // pointer to a fresh dst-allocated region.
        if dst_indirect {
            let (ty_size, ty_align) = js::return_area_layout(ctx, ty);
            let dst_ptr = format!("_dstArg{i}");
            writeln!(
                &mut prelude,
                "        const {dst_ptr} = dstRealloc(0, 0, {ty_align}, {ty_size});"
            )?;
            writeln!(
                &mut prelude,
                "        {};",
                js::lower_stmt_at(ctx, ty, "dstMem", "dstRealloc", &dst_ptr, &js_var)
            )?;
            translated_arg_exprs.push(dst_ptr);
        } else {
            js::emit_flat_lower_mem(
                ctx,
                ty,
                &js_var,
                "        ",
                &mut prelude,
                &mut translated_arg_exprs,
                &mut fresh,
                "dstMem",
                "dstRealloc",
            )?;
        }
    }

    // The trailing arg — if the caller lowered with a return-area
    // pointer — occupies one extra src slot. Two conventions in play
    // (see the sig-form emitter for the full rationale):
    //   * INNER trampoline (wasm caller): caller supplies the ret-area
    //     pointer as an extra flat slot per canon-lower.
    //   * OUTER trampoline (JS caller from the top-level export
    //     wrapper): guest-allocates — the trampoline mints a src-side
    //     buffer via `srcRealloc` and returns its pointer, letting the
    //     outer export wrapper use one code path for both direct
    //     wit-component exports and trampolined ones.
    let outer_trampoline = src_scope_path.is_empty();
    let mut src_ret_area_name: Option<String> = None;
    if indirect_return {
        if outer_trampoline {
            src_ret_area_name = Some("_srcRetPtr".to_string());
        } else {
            src_ret_area_name = Some(format!("_a[{}]", src_cursor));
            src_cursor += 1;
        }
    }
    // Phase C C8-runtime-fixup-6 — canon lower(async) callee return-area
    // slot for an Endpoint result. See sig-form Touch-point A for the
    // full contract rationale. Only applies when the trampoline is
    // wasm-imported (`!src_scope_path.is_empty()`); OUTER top-level
    // trampolines (JS caller via `callAsyncExport`) stay on the
    // "return bridged handle as JS value" shape.
    let canon_lower_async_endpoint = !src_scope_path.is_empty()
        && result_ty
            .and_then(|t| try_endpoint_from_wit_type(ctx, t))
            .is_some();
    if canon_lower_async_endpoint && src_ret_area_name.is_none() {
        src_ret_area_name = Some(format!("_a[{}]", src_cursor));
        src_cursor += 1;
    }
    let _ = src_cursor;

    // Build the return-value stanzas.
    let mut return_stmts = String::new();
    match result_ty {
        Some(ret) => {
            if indirect_return {
                // The target is canon-lifted on the dst side: it returns
                // a pointer into dstMem that carries the flat return
                // slots. INNER trampolines write results into the
                // caller wasm's supplied ret area; OUTER trampolines
                // allocate a src-side buffer up front and return its
                // pointer (guest-allocates convention).
                writeln!(
                    &mut return_stmts,
                    "        const _dstRetPtr = _target({});",
                    translated_arg_exprs.join(", ")
                )?;
                if outer_trampoline {
                    let name = js::type_slug_ty_pub(ctx, ret);
                    writeln!(
                        &mut return_stmts,
                        "        const _srcRetPtr = srcRealloc(0, 0, _align_{name}, _size_{name});"
                    )?;
                }
                let src_ret_area = src_ret_area_name.as_deref().unwrap_or("0");
                let lift_e = js::lift_expr_at(ctx, ret, "dstMem", "_dstRetPtr");
                let lower_stmt =
                    js::lower_stmt_at(ctx, ret, "srcMem", "srcRealloc", src_ret_area, "_retVal");
                writeln!(&mut return_stmts, "        const _retVal = {lift_e};")?;
                writeln!(&mut return_stmts, "        {lower_stmt};")?;
                writeln!(
                    &mut return_stmts,
                    "        if (_cabiPost) _cabiPost(_dstRetPtr);"
                )?;
                if outer_trampoline {
                    writeln!(&mut return_stmts, "        return _srcRetPtr;")?;
                }
            } else if let Some((side, payload_prim)) = try_endpoint_from_wit_type(ctx, ret) {
                // Phase C C6f — future/stream endpoint direct RETURN.
                // Phase C C8-runtime-fixup-6 — canon lower(async) shape
                // split (see sig-form Touch-point A). INNER trampolines
                // (wasm caller) write the bridged handle to `srcMem[retPtr]`
                // and return `0`; OUTER trampolines (JS caller via
                // `callAsyncExport`, `src_scope_path.is_empty()`) return
                // the bridged handle as the JS value (unchanged shape).
                let src_g = resolve_scope_primary_global_ci(wiring, src_scope_path).unwrap_or(0);
                let elem_desc = element_descriptor_pair_for_prim(&payload_prim);
                let side_lit = side.side_literal();
                writeln!(
                    &mut return_stmts,
                    "        const _retH = _target({});",
                    translated_arg_exprs.join(", ")
                )?;
                if canon_lower_async_endpoint {
                    let ret_ptr = src_ret_area_name
                        .as_deref()
                        .expect("canon_lower_async_endpoint requires src_ret_area_name to be set");
                    writeln!(
                        &mut return_stmts,
                        "        const _bridged = _bridgeEndpoint(_schedulers, \
                         _instances[{dst_g}], _retH, _schedulers, \
                         _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                        dst_g = dst_global_ci,
                        src_g = src_g,
                        side_lit_lit = js_string(side_lit),
                    )?;
                    writeln!(
                        &mut return_stmts,
                        "        _writeU32(srcMem, {ret_ptr}, _bridged);"
                    )?;
                    writeln!(&mut return_stmts, "        return 0;")?;
                } else if src_scope_path.is_empty() {
                    // Phase C C8-runtime-fixup-8 piggyback E — dead-else
                    // elision (symmetric with sig-form Touch-point E).
                    // `canon_lower_async_endpoint` = `!src_scope_path.is_empty()
                    // && Endpoint`; combined with `src_scope_path.is_empty()`
                    // below, the two guards are exhaustive under Endpoint
                    // context — the pre-fixup-7 `else { return _bridgeEndpoint(...) }`
                    // arm is unreachable and is elided (`unreachable!()` below).
                    //
                    // Phase C C8-runtime-fixup-7 — OUTER trampoline
                    // (root scope, ctx-form path — the ONLY path reached
                    // for top-level exports via `maybe_wrap_top_level_export`
                    // at src/emit/transpile.rs:5079 with `src_scope_path = &[]`).
                    // The JS caller invokes `_scheduler.callAsyncExport(
                    // this_trampoline, [], (values) => _liftFuture(values[0]))`
                    // (emitted by `emit_async_export_body` at
                    // src/emit/js.rs:2244). Per no-callback async-lift contract
                    // (`Scheduler.callAsyncExport` at src/marshal.rs:1867-1912):
                    //   1. Trampoline MUST return `0` — any non-zero triggers
                    //      the throw at src/marshal.rs:1900 (`"async lift
                    //      without Callback returned non-zero packed value <N>"`).
                    //   2. Trampoline MUST invoke `taskReturn(<value>)` on the
                    //      outer scheduler's current task so `t.returnPromise`
                    //      at src/marshal.rs:1910 resolves; `_currentOrAmbient()`
                    //      at src/marshal.rs:2184 falls back to `_ambientTask`
                    //      per fixup-3 discipline so this dispatch works even
                    //      if the trampoline runs off the `_withCurrentTask`
                    //      stack.
                    // The value passed to taskReturn is the BRIDGED (src-scope)
                    // handle — `callAsyncExport`'s `liftReturn(values)` closure
                    // sees it as `values[0]` and passes to `_liftFuture`.
                    // Related: if `_liftFuture` fails to resolve the bridged
                    // handle from `_futureTable` (defect #10 followup at
                    // fixup-8), Touch-point C activates — see design §4
                    // Touch-point C + §7 BRANCH-B'.
                    writeln!(
                        &mut return_stmts,
                        "        const _bridged = _bridgeEndpoint(_schedulers, \
                         _instances[{dst_g}], _retH, _schedulers, \
                         _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                        dst_g = dst_global_ci,
                        src_g = src_g,
                        side_lit_lit = js_string(side_lit),
                    )?;
                    writeln!(
                        &mut return_stmts,
                        "        (_lookupScheduler(_schedulers, _instances[{src_g}]) ?? _scheduler).taskReturn(_bridged);",
                        src_g = src_g,
                    )?;
                    writeln!(&mut return_stmts, "        return 0;")?;
                } else {
                    unreachable!(
                        "ctx-form Endpoint arm: canon_lower_async_endpoint || src_scope_path.is_empty() \
                         are exhaustive under Endpoint context — the trailing else is dead post-fixup-7"
                    );
                }
            } else {
                // Direct return (single flat slot). The value comes
                // back as _target(...). For scalars + handles the
                // slot is passed through verbatim. Handles need
                // scope translation via the caller's handle-lift path
                // but since Phase 2h uses ctx-level scope-idx for the
                // handle type, direct-return scalars work as-is —
                // the calling wasm interprets the returned u32 in its
                // own table. This is unchanged from Phase 2h behavior
                // for direct returns.
                writeln!(
                    &mut return_stmts,
                    "        return _target({});",
                    translated_arg_exprs.join(", ")
                )?;
            }
        }
        None => {
            writeln!(
                &mut return_stmts,
                "        _target({});",
                translated_arg_exprs.join(", ")
            )?;
        }
    }

    // Assemble the trampoline. Outer signature uses rest args so
    // `_a[cursor]` in lifter output is a valid array-index expression.
    //
    // For OUTER indirect-return trampolines, install a paired
    // `cabi_post_<name>` shim on the root instance's exports so the outer
    // JS wrapper's optional-chained release frees the src-side ret area.
    // Wrapped in a parenthesised comma so the side-effect assignment
    // happens once at load time, then the function value flows out to
    // `_instance.exports[NAME] = ...`. Endpoint-returning trampolines
    // are excluded because they hand out a bridged handle, not a
    // srcRealloc'd buffer.
    let install_cabi_post_shim = outer_trampoline
        && indirect_return
        && result_ty
            .map(|t| try_endpoint_from_wit_type(ctx, t).is_none())
            .unwrap_or(false);
    let mut out = String::new();
    if install_cabi_post_shim {
        let slug = js::type_slug_ty_pub(ctx, result_ty.unwrap());
        write!(
            &mut out,
            "(_instance.exports[{k}] = (ptr) => {{ _scopeRealloc[{sk}](ptr, _size_{slug}, _align_{slug}, 0); }}, ",
            k = js_string(&format!("cabi_post_{boundary_name}")),
            sk = js_string(&src_key),
        )?;
    }
    writeln!(&mut out, "(function(..._a) {{")?;
    writeln!(
        &mut out,
        "        // Phase 2h cross-scope trampoline: {src_key} -> {dst_key} :: {boundary_name}"
    )?;
    writeln!(
        &mut out,
        "        const srcMem = _scopeMem[{}];",
        js_string(&src_key)
    )?;
    writeln!(
        &mut out,
        "        const srcRealloc = _scopeRealloc[{}];",
        js_string(&src_key)
    )?;
    writeln!(
        &mut out,
        "        const dstMem = _scopeMem[{}];",
        js_string(&dst_key)
    )?;
    writeln!(
        &mut out,
        "        const dstRealloc = _scopeRealloc[{}];",
        js_string(&dst_key)
    )?;
    // Phase C C8-runtime-fixup-4 — mirror of the sig-form trampoline's
    // `_target` wrap when the ctx-level result type is a future<T> /
    // stream<T> endpoint.
    let callee_is_async_lifted = result_ty
        .and_then(|t| try_endpoint_from_wit_type(ctx, t))
        .is_some();
    write_cross_scope_target_binding(
        &mut out,
        dst_global_ci,
        boundary_name,
        callee_is_async_lifted,
    )?;
    writeln!(
        &mut out,
        "        const _cabiPost = _instances[{g}][{k}];",
        g = dst_global_ci,
        k = js_string(&format!("cabi_post_{boundary_name}"))
    )?;
    out.push_str(&prelude);
    out.push_str(&return_stmts);
    write!(&mut out, "    }})")?;
    if install_cabi_post_shim {
        write!(&mut out, ")")?;
    }
    Ok(out)
}

/// A return type is indirect if it flattens to more than one slot, OR
/// if it's a compound aggregate that canon-lift always returns via a
/// pointer regardless of flat count (records with a single scalar field
/// still flatten to 1 slot in canon-lift's flat-return form, but
/// wit-parser exposes them as an aggregate — safest to route through
/// the memory-based helpers).
fn is_indirect_return_type(ctx: &Ctx<'_>, ty: &wit_parser::Type) -> bool {
    use wit_parser::{Type, TypeDefKind};
    match ty {
        Type::String | Type::ErrorContext => true,
        Type::Id(id) => {
            let td = ctx.typedef(*id);
            match &td.kind {
                TypeDefKind::Record(_)
                | TypeDefKind::Tuple(_)
                | TypeDefKind::List(_)
                | TypeDefKind::Variant(_)
                | TypeDefKind::Option(_)
                | TypeDefKind::Result(_) => true,
                TypeDefKind::Type(inner) => is_indirect_return_type(ctx, inner),
                _ => false,
            }
        }
        _ => false,
    }
}

fn grow_u32(v: &mut Vec<u32>, target_len: usize, fill: u32) {
    while v.len() < target_len {
        v.push(fill);
    }
}

// ============================================================
//  Base64 encoder — dependency-free (no `base64` crate).
// ============================================================

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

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

// Walk-correctness #3 Step 2 — unit tests for activation_id stamping
// and the `activations_of` reverse index. Uses `90-nested-simple.wasm`
// as a single-activation baseline.
#[cfg(test)]
mod activation_id_tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn fixture_bytes(name: &str) -> Vec<u8> {
        let manifest = env!("CARGO_MANIFEST_DIR");
        let path = PathBuf::from(manifest)
            .join("tests/fixtures/wasm")
            .join(name);
        fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
    }

    #[test]
    fn nested_simple_has_one_activation_at_zero() {
        let bytes = fixture_bytes("90-nested-simple.wasm");
        let wiring = extract_wiring(&bytes).expect("extract_wiring");

        // Root scope activated by nothing.
        assert!(
            wiring.activations_of.get(&Vec::<u32>::new()).is_none(),
            "root scope must never appear in activations_of"
        );

        // Nested scope [0] activated exactly once.
        let activations = wiring
            .activations_of
            .get(&vec![0u32])
            .expect("nested [0] must have at least one activation");
        assert_eq!(activations.len(), 1, "expected exactly one activation");

        // The activation_id on the entry must match the rec's field.
        let entry = &activations[0];
        assert_eq!(entry.activation_id, entry.rec.activation_id);

        // And the outer scope is root.
        assert_eq!(entry.outer_scope, Vec::<u32>::new());
    }

    #[test]
    fn plural_helper_agrees_with_singular_on_single_activation() {
        let bytes = fixture_bytes("90-nested-simple.wasm");
        let wiring = extract_wiring(&bytes).expect("extract_wiring");
        let plural = find_activating_instantiates(&wiring, &[0]);
        assert_eq!(plural.len(), 1);
        let (singular_scope, singular_rec) =
            find_activating_instantiate(&wiring, &[0]).expect("singular find");
        assert_eq!(plural[0].0, singular_scope);
        assert_eq!(plural[0].1.nested_path, singular_rec.nested_path);
        assert_eq!(plural[0].1.activation_id, singular_rec.activation_id);
    }
}

// PR 4 Phase A (batch 65) — witnesses for `populate_wit_import_consumers`.
// Locks the inverse-map's shape + set-semantics so batches 66-68 can
// consume the pass without re-deriving invariants:
//
//   * single-consumer entries → `BTreeSet.len() == 1`
//     (feeds `SuspendSite::LocalDriverAt(<i>)` at wrap sites);
//   * multi-consumer entries → `BTreeSet.len() > 1`
//     (feeds batch 68's fail-loud bail under Option A per sub-scout
//     §7 D1);
//   * union-across-activations preserved — a forward entry whose
//     value has two candidate WIT surfaces fans out into two distinct
//     KEYS in the inverse map;
//   * absent entries → `map.get(...) == None`
//     (batch 66's wrap sites fall through to `SuspendSite::Legacy`);
//   * stability — two identical wirings produce identical maps
//     (guaranteed by `BTreeMap` + `BTreeSet` ordering).
//
// Uses synthetic `Wiring::default()` construction rather than a wasm
// fixture: the inverse pass is `core_import_provenance`-shape-driven
// only, so a hand-populated forward map is the minimal-blast-radius
// witness. Fixture-based coverage arrives in batch 68's multi-consumer
// bail witness (§8.1) once the enum + wrap-site plumbing is live.
#[cfg(test)]
mod wit_import_consumers_tests {
    use super::*;

    fn ns_fn(ns: &str, fn_name: &str) -> (String, String) {
        (ns.to_string(), fn_name.to_string())
    }

    fn fwd_key(
        scope: &[u32],
        local_ci: u32,
        imp_mod: &str,
        imp_field: &str,
    ) -> (Vec<u32>, u32, String, String) {
        (
            scope.to_vec(),
            local_ci,
            imp_mod.to_string(),
            imp_field.to_string(),
        )
    }

    fn one_hit(ns: &str, fn_name: &str) -> BTreeSet<(String, String)> {
        let mut s = BTreeSet::new();
        s.insert(ns_fn(ns, fn_name));
        s
    }

    #[test]
    fn p3_c_batch65_populate_wit_import_consumers_returns_inverse_map() {
        let mut wiring = Wiring::default();
        // Entry 1: wire `env.log` at scope root / local ci 0 →
        // WIT surface `$root::log-i32`. Single consumer.
        wiring
            .core_import_provenance
            .insert(fwd_key(&[], 0, "env", "log"), one_hit("$root", "log-i32"));
        // Entry 2: wire `env.log` at scope [0] / local ci 0 →
        // same WIT surface `$root::log-i32`. Second consumer of the
        // same WIT import — multi-consumer case.
        wiring
            .core_import_provenance
            .insert(fwd_key(&[0], 0, "env", "log"), one_hit("$root", "log-i32"));
        // Entry 3: wire `wasi:io/streams@0.2.3.[method]drop-input-stream`
        // at scope [1] / local ci 2 → its own WIT surface. Single
        // consumer, distinct WIT key.
        wiring.core_import_provenance.insert(
            fwd_key(
                &[1],
                2,
                "wasi:io/streams@0.2.3",
                "[method]drop-input-stream",
            ),
            one_hit("wasi:io/streams@0.2.3", "[method]drop-input-stream"),
        );
        // Entry 4: multi-activation forward entry — one wire, two
        // candidate WIT surfaces (Step 7 union). Fans OUT into two
        // KEYS in the inverse map; must not collapse.
        let mut multi_hits = BTreeSet::new();
        multi_hits.insert(ns_fn("$root", "sync-log"));
        multi_hits.insert(ns_fn("$root", "async-log"));
        wiring
            .core_import_provenance
            .insert(fwd_key(&[2], 3, "env", "multilog"), multi_hits);

        let inverse = populate_wit_import_consumers(&wiring);

        // Multi-consumer WIT surface: `$root::log-i32` reached by both
        // (root, ci 0) and ([0], ci 0). Assert both are present +
        // set len == 2.
        let log_consumers = inverse
            .get(&ns_fn("$root", "log-i32"))
            .expect("$root::log-i32 must have consumers");
        assert_eq!(
            log_consumers.len(),
            2,
            "expected 2 consumers of $root::log-i32, got {log_consumers:?}"
        );
        assert!(log_consumers.contains(&(vec![], 0u32)));
        assert!(log_consumers.contains(&(vec![0u32], 0u32)));

        // Single-consumer WIT surface: len == 1.
        let drop_consumers = inverse
            .get(&ns_fn("wasi:io/streams@0.2.3", "[method]drop-input-stream"))
            .expect("drop-input-stream must have a consumer");
        assert_eq!(drop_consumers.len(), 1);
        assert!(drop_consumers.contains(&(vec![1u32], 2u32)));

        // Multi-activation fan-out: BOTH WIT surfaces must appear as
        // distinct KEYS, each pointing at the single wire ([2], 3).
        let sync_consumers = inverse
            .get(&ns_fn("$root", "sync-log"))
            .expect("$root::sync-log must fan out");
        let async_consumers = inverse
            .get(&ns_fn("$root", "async-log"))
            .expect("$root::async-log must fan out");
        assert_eq!(sync_consumers.len(), 1);
        assert_eq!(async_consumers.len(), 1);
        assert!(sync_consumers.contains(&(vec![2u32], 3u32)));
        assert!(async_consumers.contains(&(vec![2u32], 3u32)));

        // Absent WIT surface: no entry → `None` (batch 66's Legacy
        // fall-through relies on this).
        assert!(inverse.get(&ns_fn("$root", "not-a-real-wit-fn")).is_none());

        // Stability: rebuilding the map from the same wiring must
        // produce byte-identical output.
        let inverse_again = populate_wit_import_consumers(&wiring);
        assert_eq!(inverse, inverse_again);
    }

    #[test]
    fn p3_c_batch65_empty_wiring_returns_empty_map() {
        let wiring = Wiring::default();
        let inverse = populate_wit_import_consumers(&wiring);
        assert!(
            inverse.is_empty(),
            "empty wiring must yield empty inverse map"
        );
    }
}
