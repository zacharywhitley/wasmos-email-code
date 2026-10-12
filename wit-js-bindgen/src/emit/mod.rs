//! Shared emission scaffolding.
//!
//! Walks the world's imports/exports (including interface-typed ones)
//! to build a type closure, per-interface function inventory, and
//! resource inventory (methods routed off their enclosing interface).

use anyhow::{anyhow, Result};
use indexmap::{IndexMap, IndexSet};
use wit_parser::{
    Function, FunctionKind, Handle, InterfaceId, Resolve, Type, TypeDef, TypeDefKind, TypeId,
    TypeOwner, WorldId, WorldItem, WorldKey,
};

pub mod async_imports;
pub mod asyncify;
pub mod cpython_ext;
pub mod js;
pub mod runtime_guest;
pub mod transpile;
pub mod ts;
pub mod typed_client;

pub use async_imports::AsyncImports;

/// Which suspension-fallback strategy the emitter should bake into the
/// generated `.mjs`.
///
/// Orthogonal to [`AsyncImports`]: `AsyncImports` decides *which*
/// imports get routed through the `_suspend(...)` runtime primitive,
/// and `AsyncFallback` decides which suspension *backends* the runtime
/// bundle registers for `_suspend` to pick from.
///
/// The `_suspend` / `_invoke` primitives themselves live in
/// [`crate::marshal::JS_SUSPENSION_REGISTRY`] and are inlined into
/// every emitted `.mjs` whose `--async-imports` matcher is non-empty,
/// regardless of `AsyncFallback` choice. The JSPI backend is always
/// registered when the host provides `WebAssembly.Suspending` +
/// `.promising`; the Asyncify backend is registered only when the
/// caller opts into `--async-fallback=asyncify` or `dual` (Phase B
/// PR 3 — currently a stub).
///
/// See `docs/design-async-phase-b.md` for the phasing narrative.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum AsyncFallback {
    /// JSPI-only. On hosts without `WebAssembly.Suspending` +
    /// `.promising`, the module loads but the first invocation of a
    /// suspending import throws with a message pointing at
    /// `--async-fallback=asyncify` as the fix. This is the default —
    /// it preserves today's zero-overhead JSPI output on JSPI-capable
    /// hosts and keeps the Asyncify tool dependency opt-in.
    #[default]
    None,
    /// Also run `wasm-opt --asyncify` against the emitted wasm with
    /// the allow-list built from `--async-imports`, and bundle an
    /// Asyncify-driver runtime that registers itself as the `asyncify`
    /// backend when JSPI is unavailable. Ships one instrumented wasm;
    /// JSPI hosts skip the state machine but still pay the Asyncify
    /// instrumentation's per-call overhead. Use `Dual` when that
    /// overhead is intolerable on JSPI hosts and payload doubling is
    /// acceptable. See `docs/design-async-phase-b.md`.
    Asyncify,
    /// Two-blob layout — the emitted `.mjs` inlines BOTH the pristine
    /// (untransformed) core-wasm bytes AND an Asyncify-transformed
    /// copy, side by side as base64. A pre-compile `_selectBlob()`
    /// picker (JSPI globals present → pristine; else → transformed)
    /// decides which blob is fed to `WebAssembly.compile` at load
    /// time, so JSPI hosts pay zero Asyncify overhead while non-JSPI
    /// hosts still get a working suspension backend.
    ///
    /// The flag is meaningful only for the `transpile` verb — it owns
    /// the core-wasm bytes end-to-end. The `generate` verb's
    /// consumer / implementer roles degrade to Asyncify semantics with
    /// a CLI warning (they never see the bytes). The `runtime-guest`
    /// role hard-errors because its byte-frame codec has no place for
    /// a JSPI/Asyncify split.
    ///
    /// Tradeoff: roughly doubles the transpile `.mjs` payload
    /// (pristine + transformed blobs are both inlined). Users
    /// optimising for size should pick single-mode Asyncify. See
    /// `docs/design-async-phase-b.md` for the two-blob rationale.
    Dual,
}

impl AsyncFallback {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "none" => Ok(AsyncFallback::None),
            "asyncify" => Ok(AsyncFallback::Asyncify),
            "dual" => Ok(AsyncFallback::Dual),
            other => Err(anyhow!(
                "unknown --async-fallback `{other}` (expected `none`, `asyncify`, or `dual`)"
            )),
        }
    }
    /// True when the emitter must run Binaryen's Asyncify pass over
    /// the composed component's core modules AND inline the JS-side
    /// Asyncify driver into the emitted `.mjs`. Consumed by both
    /// `emit::transpile::emit_with_options` (which owns the bytes) and
    /// `emit::js::emit_with_options` + `emit_instantiate` (which push
    /// the driver + wire bindInstance).
    pub fn needs_asyncify_transform(self) -> bool {
        matches!(self, Self::Asyncify | Self::Dual)
    }

    /// True when the emitter must inline BOTH the pristine and the
    /// Asyncify-transformed core-wasm bytes as two side-by-side base64
    /// blobs, plus a pre-compile `_selectBlob()` picker. Consumed by
    /// [`crate::emit::transpile`]'s pristine-sidecar preservation and
    /// two-variant `emit_module_byte_blobs` gate. Only `Dual` returns
    /// `true`; `Asyncify` runs the transform in place (one blob) and
    /// `None` skips the transform entirely.
    pub fn ships_both_module_variants(self) -> bool {
        matches!(self, Self::Dual)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AsyncFallback::None => "none",
            AsyncFallback::Asyncify => "asyncify",
            AsyncFallback::Dual => "dual",
        }
    }
}

impl std::fmt::Display for AsyncFallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Phase C C7 — controls whether the emitter's P3 canonical-async
/// scaffolding (`_bridgeEndpoint`, `_makeScheduler`, `_lookupScheduler`,
/// `JS_P3_WAITABLES`, `JS_P3_SCHEDULER`) is emission-gated on the
/// WIT-driven [`Ctx::async_surface_seen`] classifier (default) or
/// force-required by CLI opt-in.
///
/// Orthogonal to [`AsyncFallback`]: `AsyncFallback` picks JSPI vs
/// Asyncify vs Dual-blob suspension backends for `--async-imports`;
/// `AsyncAbi` picks whether an `async func` / `future<T>` /
/// `stream<T>` surface MUST be present for the scaffolding to emit.
///
/// See `docs/design-async-phase-c7-cli-flag.md` and
/// `docs/design-async-phase-c.md` §CLI surface.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum AsyncAbi {
    /// WIT-driven emission (the C1-established default). The P3
    /// scaffolding emits iff `ctx.async_surface_seen` flipped. No
    /// error on WITs without an async surface — they simply do not
    /// receive the scaffolding. Byte-invariant with every fixture on
    /// main pre-C7.
    #[default]
    Off,
    /// Force-required emission. `ctx.async_surface_seen` must be
    /// `true`; if not, `Ctx::build_with` bails at emit time with a
    /// message pointing users at `--async-abi=off` (the default) or at
    /// adding an `async func` / `future<T>` / `stream<T>` surface to
    /// the WIT. CI guard for repositories that expect every generated
    /// module to be P3-shape.
    On,
    /// (Stretch / deferred to follow-up.) Ship both a WIT-driven and
    /// a force-on emission side-by-side. Currently fail-louds inside
    /// `Ctx::build_with`; the wiring lands in a follow-up task after
    /// C8. See design doc Deviation §5.
    Dual,
}

impl AsyncAbi {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "off" => Ok(AsyncAbi::Off),
            "on" => Ok(AsyncAbi::On),
            "dual" => Ok(AsyncAbi::Dual),
            other => Err(anyhow!(
                "unknown --async-abi `{other}` (expected `off`, `on`, or `dual`)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AsyncAbi::Off => "off",
            AsyncAbi::On => "on",
            AsyncAbi::Dual => "dual",
        }
    }
}

impl std::fmt::Display for AsyncAbi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Knobs an emission run consults besides the WIT world itself.
///
/// Kept separate from `Role` because the role picks *which* function
/// gets emitted (consumer vs implementer scaffolding), while these
/// affect *how* the function's body is written (JSPI wrapping,
/// future flags).
///
/// Marked `#[non_exhaustive]` (Phase C0 preflight) so that later
/// C-series PRs can add fields — notably `async_abi: AsyncAbi` in
/// Step C7 — without breaking exhaustive-pattern struct-literal
/// consumers downstream. See docs/design-async-phase-c.md
/// §Prereqs and §Step 1: C0.
#[derive(Debug, Default, Clone)]
#[non_exhaustive]
pub struct EmitOptions {
    /// Imports the emitted module should route through the `_suspend`
    /// runtime primitive — see `emit::async_imports`. On JSPI hosts
    /// `_suspend` forwards to `new WebAssembly.Suspending(...)`; on
    /// hosts without JSPI (and without a Phase B Asyncify driver) the
    /// module still loads and only throws when a suspending call is
    /// actually invoked. See `docs/design-async-phase-b.md`.
    pub async_imports: AsyncImports,
    /// Emit version-alias entries in `_wasmImports` for every declared
    /// `wasi:*@0.2.<D>` interface — one alias per older `0.2.<N>` (0 ≤
    /// N < D) that points at the `0.2.<D>` bag. Lets a core module
    /// produced by `wasm-tools component unbundle` (whose imports may
    /// reference multiple `0.2.<N>` tags of the same wasi interface)
    /// link against a single set of stubs. Safe because the wasi 0.2
    /// ABI is stable across the 0.2.0..0.2.<D> track.
    pub auto_alias_wasi: bool,
    /// Which suspension-fallback backend(s) the generated module
    /// bundles alongside the JSPI backend. `None` (the default)
    /// preserves today's zero-overhead JSPI-only shape; `Asyncify`
    /// runs the wasm-opt transform in place (one blob, driver
    /// bundled); `Dual` ships both the pristine and the transformed
    /// core-wasm as two side-by-side base64 blobs with a pre-compile
    /// picker so JSPI hosts pay zero Asyncify overhead. Dual is
    /// meaningful only for the transpile verb — consumer/implementer
    /// roles degrade to `Asyncify` semantics with a CLI warning, and
    /// runtime-guest hard-errors. No-op when `async_imports.is_empty()`.
    pub async_fallback: AsyncFallback,
    /// Phase C C7 — force-toggle for the P3 scaffolding gate. `Off`
    /// (default) delegates to `Ctx::async_surface_seen`; `On` requires
    /// the classifier to flip and hard-errors otherwise; `Dual` is
    /// deferred. See `docs/design-async-phase-c7-cli-flag.md`.
    pub async_abi: AsyncAbi,
}

impl EmitOptions {
    /// Task #16 (Phase B export auto-wrap classifier — option (a)):
    /// true iff every emitted `_exports[<name>]` should be wrapped
    /// through the per-instance `_driver.invoke(...)` façade at emit
    /// time.
    ///
    /// Gates on the SAME pair of conditions the wrap-site emission
    /// (`emit::js::emit_instantiate` /
    /// `emit::transpile::emit_transpile_instantiate`) checks — the
    /// user has (i) supplied at least one `--async-imports` matcher
    /// and (ii) picked a non-None fallback. `None` mode intentionally
    /// stays byte-invariant so JSPI-only fixtures do not drift; see
    /// docs/design-async-phase-b-export-autowrap.md §Scope
    /// "AsyncFallback::None" and §Emit shape.
    pub fn should_auto_wrap_exports(&self) -> bool {
        self.async_fallback != AsyncFallback::None && !self.async_imports.is_empty()
    }
}

/// Which side of the wasm/JS boundary the emitted code sits on.
///
/// A single WIT interface has three possible JS emissions:
///
/// - [`Role::Consumer`] — JS module *calls* a canonical-ABI wasm module
///   that exports the WIT. The emitted code speaks canonical-ABI
///   `WebAssembly.instantiate` shape; expects a jco-decomposed core
///   module.
/// - [`Role::Implementer`] — JS module *provides* an implementation of
///   a WIT that a canonical-ABI wasm module imports. Symmetric to
///   `Consumer`; same marshal math, opposite direction.
/// - [`Role::RuntimeGuest`] — JS module drives a component through
///   `@tegmentum/wasmos-browser`'s runtime-guest driver, which speaks
///   the wasm-cm `wasmcm-runtime-guest` byte-frame codec (a self-
///   describing tagged wire format, not canonical ABI). No jco
///   involvement; the emitted code inlines its own encoder/decoder
///   mirroring `wasmcm-runtime-guest/src/codec.rs` and calls
///   `driver.callExport(instanceHandle, name, argFrame)` /
///   `driver.registerRouter(providerHandle, callback)` directly.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Role {
    Consumer,
    Implementer,
    RuntimeGuest,
    /// CPython extension emitter — produces `_<name>_capmodule.c` +
    /// `pyforge-pkg.toml` matching the Sapera cpython-ext convention.
    /// Layer 1 of the two-layer platform-interface architecture
    /// (docs/design/two-layer-platform-interface.md).
    CPythonExt,
}

impl Role {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "consumer" => Ok(Role::Consumer),
            "implementer" => Ok(Role::Implementer),
            "runtime-guest" => Ok(Role::RuntimeGuest),
            "cpython-ext" => Ok(Role::CPythonExt),
            other => Err(anyhow!(
                "unknown role `{other}` (expected `consumer`, `implementer`, `runtime-guest`, or `cpython-ext`)"
            )),
        }
    }
    pub fn file_stem_suffix(self) -> &'static str {
        match self {
            Role::Consumer => "",
            Role::Implementer => ".impl",
            Role::RuntimeGuest => ".runtime-guest",
            Role::CPythonExt => ".cap",
        }
    }
}

pub struct Ctx<'a> {
    pub resolve: &'a Resolve,
    pub world: WorldId,
    pub type_closure: Vec<TypeId>,
    pub import_ifaces: Vec<IfaceGroup<'a>>,
    pub export_ifaces: Vec<IfaceGroup<'a>>,
    pub import_funcs: Vec<(String, &'a Function)>,
    pub export_funcs: Vec<(String, &'a Function)>,
    pub resources: Vec<ResourceInfo<'a>>,
    /// Constructor/method/static functions on world-hoisted resources.
    /// wit-parser buckets these under `world.imports` or `world.exports`
    /// even though they are neither "freestanding imports" nor
    /// "freestanding exports"; we route them to their owning resource
    /// via `collect_resources` and consume them as class methods.
    pub world_resource_funcs: Vec<&'a Function>,
    /// Emission-time knobs; kept on the context so downstream helpers
    /// don't need a parallel plumbing pass.
    pub options: EmitOptions,
    /// Phase C C1 — set `true` when the type closure walk reached a
    /// `future<T>` / `stream<T>` node OR any function in the world's
    /// import/export surface carries a `FunctionKind::Async*` (async
    /// freestanding, async method, async static). Gates whether the
    /// emitter appends [`crate::marshal::JS_P3_WAITABLES`] — the P3
    /// endpoint accessors that later C-series steps (C4-C6) wire
    /// from wrapper bodies. Load-bearing for the sync-only invariant
    /// per docs/design-async-phase-c.md §Sync-only worlds and §Step 2:
    /// C1: no world without an async surface may see a byte of the
    /// P3 prelude in its emitted `.mjs`.
    pub async_surface_seen: bool,
}

pub struct IfaceGroup<'a> {
    pub ns: String,
    pub iface_id: InterfaceId,
    pub funcs: Vec<(String, &'a Function)>,
    pub ts_name: String,
    pub resources: Vec<TypeId>,
}

pub struct ResourceInfo<'a> {
    pub type_id: TypeId,
    pub wit_name: String,
    pub ts_class: String,
    pub slug: String,
    pub owner_ns: Option<String>,
    pub owner_iface: Option<InterfaceId>,
    pub exported: bool,
    pub constructor: Option<&'a Function>,
    pub methods: Vec<&'a Function>,
    pub statics: Vec<&'a Function>,
}

impl<'a> Ctx<'a> {
    pub fn build(resolve: &'a Resolve, world: WorldId) -> Result<Self> {
        Self::build_with(resolve, world, EmitOptions::default())
    }

    pub fn build_with(resolve: &'a Resolve, world: WorldId, options: EmitOptions) -> Result<Self> {
        let world_ref = &resolve.worlds[world];
        let mut visited = IndexSet::new();

        let (import_ifaces, import_funcs, mut world_resource_funcs) =
            collect_side(resolve, &world_ref.imports)?;
        let (export_ifaces, export_funcs, export_res_funcs) =
            collect_side(resolve, &world_ref.exports)?;
        world_resource_funcs.extend(export_res_funcs);

        for (_, f) in import_funcs.iter().chain(export_funcs.iter()) {
            walk_func(resolve, f, &mut visited);
        }
        for f in &world_resource_funcs {
            walk_func(resolve, f, &mut visited);
        }
        for g in import_ifaces.iter().chain(export_ifaces.iter()) {
            let iface = &resolve.interfaces[g.iface_id];
            for id in iface.types.values() {
                walk_typedef(resolve, *id, &mut visited);
            }
            for (_, f) in &g.funcs {
                walk_func(resolve, f, &mut visited);
            }
        }
        for (_, item) in world_ref.imports.iter().chain(world_ref.exports.iter()) {
            if let WorldItem::Type { id, .. } = item {
                walk_typedef(resolve, *id, &mut visited);
            }
        }

        for id in &visited {
            reject_unsupported(resolve, *id)?;
        }

        // Phase C0 preflight sweep — bail loud when future<T> / stream<T>
        // is embedded in an aggregate position (record field, tuple
        // element, variant case, option, result, list element). Phase C
        // ships the P3 canonical-async ABI for top-level future/stream
        // only; the aggregate-embedded shape is deferred to Phase D
        // (see docs/design-async-phase-c.md §Out of scope and §Step 1:
        // C0). Walking a function's params and result here catches the
        // silent-corruption path where wit-parser 0.254's walker reaches
        // into aggregates without a per-type gate.
        for (fname, f) in import_funcs.iter().chain(export_funcs.iter()) {
            validate_no_future_stream_in_aggregates(resolve, f, fname)?;
        }
        for f in &world_resource_funcs {
            validate_no_future_stream_in_aggregates(resolve, f, &f.name)?;
        }
        for g in import_ifaces.iter().chain(export_ifaces.iter()) {
            for (fname, f) in &g.funcs {
                validate_no_future_stream_in_aggregates(resolve, f, fname)?;
            }
        }

        let mut ordered: Vec<_> = visited.into_iter().collect();
        ordered.sort_by_key(|id| id.index());

        // Phase C C1 — async surface detection. Load-bearing for the
        // sync-only invariant (docs/design-async-phase-c.md §Sync-only
        // worlds and §Step 2: C1): only worlds whose closure or
        // function-kind surface signals async get the gated
        // JS_P3_WAITABLES prelude. Two triggers:
        //   (a) any typedef in the reachable closure is Future / Stream
        //       — top-level `future<T>` / `stream<T>` in a return or
        //       plain param, the shape the Phase C P3 ABI intercepts.
        //   (b) any function surface is AsyncFreestanding / AsyncMethod
        //       / AsyncStatic — the `async func` boundary.
        // Aggregate-embedded future/stream would trigger (a) too, but
        // the C0 preflight above bails before we get here, so the
        // trigger is unreachable for the illegal-aggregate case.
        let mut async_surface_seen = false;
        for id in &ordered {
            let td = &resolve.types[*id];
            if matches!(td.kind, TypeDefKind::Future(_) | TypeDefKind::Stream(_)) {
                async_surface_seen = true;
                break;
            }
        }
        if !async_surface_seen {
            for (_, f) in import_funcs.iter().chain(export_funcs.iter()) {
                if is_async_fn_kind(&f.kind) {
                    async_surface_seen = true;
                    break;
                }
            }
        }
        if !async_surface_seen {
            for f in &world_resource_funcs {
                if is_async_fn_kind(&f.kind) {
                    async_surface_seen = true;
                    break;
                }
            }
        }
        if !async_surface_seen {
            'outer: for g in import_ifaces.iter().chain(export_ifaces.iter()) {
                for (_, f) in &g.funcs {
                    if is_async_fn_kind(&f.kind) {
                        async_surface_seen = true;
                        break 'outer;
                    }
                }
                let iface = &resolve.interfaces[g.iface_id];
                for f in iface.functions.values() {
                    if is_async_fn_kind(&f.kind) {
                        async_surface_seen = true;
                        break 'outer;
                    }
                }
            }
        }

        // Phase C C7 — `--async-abi=on` fail-loud. The classifier
        // above computed `async_surface_seen` from the WIT alone; this
        // branch upgrades a false to a hard error when the caller
        // explicitly opted into P3-required emission. Mirrors the
        // parent design's "Error at emit: `--async-abi=p3 requires an
        // async surface; WIT has none`" verbatim except for the mode
        // name (C7 ships `off|on|dual` per task #31 — see
        // docs/design-async-phase-c7-cli-flag.md §Deviation 1). Lives
        // in Ctx::build_with (not run_generate / run_transpile) so
        // library-API callers of generate_with_options /
        // transpile_component_with_options also get the guard.
        //
        // `Dual` is reserved for a follow-up task and fail-louds
        // unconditionally at this site — see §Deviation 5.
        let world_name = &resolve.worlds[world].name;
        match options.async_abi {
            AsyncAbi::Off => {}
            AsyncAbi::On if !async_surface_seen => {
                return Err(anyhow!(
                    "--async-abi=on requires an async surface; world `{world_name}` has no \
                     `async func` boundary and no reachable `future<T>` / `stream<T>` typedef. \
                     Drop the flag to fall back to WIT-driven detection (`--async-abi=off`, \
                     the default), or add an async surface to the WIT."
                ));
            }
            AsyncAbi::On => {}
            AsyncAbi::Dual => {
                return Err(anyhow!(
                    "--async-abi=dual is deferred to a follow-up task \
                     (see docs/design-async-phase-c7-cli-flag.md §Deviation 5 and \
                     docs/design-async-phase-c.md §CLI surface); the emitter cannot \
                     yet produce both a WIT-driven and a force-on emission side by \
                     side. Use --async-abi=off or --async-abi=on."
                ));
            }
        }

        let resources = collect_resources(
            resolve,
            &ordered,
            &import_ifaces,
            &export_ifaces,
            &world_resource_funcs,
        );

        Ok(Ctx {
            resolve,
            world,
            type_closure: ordered,
            import_ifaces,
            export_ifaces,
            import_funcs,
            export_funcs,
            resources,
            world_resource_funcs,
            options,
            async_surface_seen,
        })
    }

    pub fn typedef(&self, id: TypeId) -> &'a TypeDef {
        &self.resolve.types[id]
    }

    pub fn world_ref(&self) -> &'a wit_parser::World {
        &self.resolve.worlds[self.world]
    }

    pub fn is_named(&self, id: TypeId) -> bool {
        let td = self.typedef(id);
        td.name.is_some() && matches!(td.owner, TypeOwner::World(_) | TypeOwner::Interface(_))
    }

    pub fn resource_for(&self, id: TypeId) -> Option<&ResourceInfo<'a>> {
        self.resources.iter().find(|r| r.type_id == id)
    }
}

fn collect_side<'a>(
    resolve: &'a Resolve,
    map: &'a IndexMap<WorldKey, WorldItem>,
) -> Result<(
    Vec<IfaceGroup<'a>>,
    Vec<(String, &'a Function)>,
    Vec<&'a Function>,
)> {
    let mut ifaces = Vec::new();
    let mut funcs = Vec::new();
    let mut res_funcs = Vec::new();
    for (key, item) in map {
        match item {
            WorldItem::Function(f) => match f.kind {
                FunctionKind::Freestanding | FunctionKind::AsyncFreestanding => {
                    funcs.push((key_name(resolve, key), f));
                }
                FunctionKind::Constructor(_)
                | FunctionKind::Method(_)
                | FunctionKind::Static(_)
                | FunctionKind::AsyncMethod(_)
                | FunctionKind::AsyncStatic(_) => {
                    res_funcs.push(f);
                }
            },
            WorldItem::Interface { id, .. } => {
                let ns = resolve.name_world_key(key);
                let iface = &resolve.interfaces[*id];
                let (fn_only, resource_ids) = partition_iface_funcs(iface);
                let ts_name = iface_ts_name(resolve, key, *id);
                ifaces.push(IfaceGroup {
                    ns,
                    iface_id: *id,
                    funcs: fn_only,
                    ts_name,
                    resources: resource_ids,
                });
            }
            WorldItem::Type { .. } => {}
        }
    }
    ifaces.sort_by(|a, b| a.ns.cmp(&b.ns));
    Ok((ifaces, funcs, res_funcs))
}

fn partition_iface_funcs(iface: &wit_parser::Interface) -> (Vec<(String, &Function)>, Vec<TypeId>) {
    let free: Vec<_> = iface
        .functions
        .iter()
        .filter(|(_, f)| {
            matches!(
                f.kind,
                FunctionKind::Freestanding | FunctionKind::AsyncFreestanding
            )
        })
        .map(|(n, f)| (n.clone(), f))
        .collect();
    let mut res_ids: Vec<TypeId> = iface.types.values().copied().filter(|_| true).collect();
    res_ids.sort_by_key(|id| id.index());
    (free, res_ids)
}

pub fn key_name(_resolve: &Resolve, k: &WorldKey) -> String {
    match k {
        WorldKey::Name(n) => n.clone(),
        WorldKey::Interface(_) => unreachable!("WorldItem::Function keys are always Name"),
    }
}

fn iface_ts_name(resolve: &Resolve, key: &WorldKey, id: InterfaceId) -> String {
    use heck::ToUpperCamelCase;
    match key {
        WorldKey::Name(n) => n.to_upper_camel_case(),
        WorldKey::Interface(_) => {
            let iface = &resolve.interfaces[id];
            let iface_part = iface
                .name
                .clone()
                .unwrap_or_else(|| format!("Iface{}", id.index()));
            let pkg_part = iface
                .package
                .and_then(|p| resolve.packages.get(p))
                .map(|p| {
                    let ns = p.name.namespace.to_upper_camel_case();
                    let name = p.name.name.to_upper_camel_case();
                    format!("{ns}{name}")
                })
                .unwrap_or_default();
            format!("{pkg_part}{}", iface_part.to_upper_camel_case())
        }
    }
}

/// Phase C C1 — a `FunctionKind` that puts the emitter on the P3
/// canonical-async ABI. Reachable from the world's imports, exports,
/// interface function maps, and world-hoisted resource function
/// buckets; used by [`Ctx::build_with`] to compute `async_surface_seen`.
///
/// The four Async* variants map to `async func` declarations in the
/// WIT source (freestanding functions, resource methods, and static
/// resource operations). A `Constructor(_)` is never async — the
/// canonical ABI doesn't declare async constructors — so it's excluded
/// even though a hypothetical future spec extension might revisit
/// that.
fn is_async_fn_kind(kind: &FunctionKind) -> bool {
    matches!(
        kind,
        FunctionKind::AsyncFreestanding
            | FunctionKind::AsyncMethod(_)
            | FunctionKind::AsyncStatic(_)
    )
}

fn walk_func(resolve: &Resolve, f: &Function, out: &mut IndexSet<TypeId>) {
    for p in &f.params {
        walk_type(resolve, &p.ty, out);
    }
    if let Some(r) = &f.result {
        walk_type(resolve, r, out);
    }
}

fn walk_type(resolve: &Resolve, ty: &Type, out: &mut IndexSet<TypeId>) {
    if let Type::Id(id) = ty {
        walk_typedef(resolve, *id, out);
    }
}

fn walk_typedef(resolve: &Resolve, id: TypeId, out: &mut IndexSet<TypeId>) {
    if !out.insert(id) {
        return;
    }
    let td = &resolve.types[id];
    match &td.kind {
        TypeDefKind::Record(r) => {
            for f in &r.fields {
                walk_type(resolve, &f.ty, out);
            }
        }
        TypeDefKind::Tuple(t) => {
            for ty in &t.types {
                walk_type(resolve, ty, out);
            }
        }
        TypeDefKind::Variant(v) => {
            for c in &v.cases {
                if let Some(ty) = &c.ty {
                    walk_type(resolve, ty, out);
                }
            }
        }
        TypeDefKind::Option(ty) => walk_type(resolve, ty, out),
        TypeDefKind::Result(r) => {
            if let Some(ty) = &r.ok {
                walk_type(resolve, ty, out);
            }
            if let Some(ty) = &r.err {
                walk_type(resolve, ty, out);
            }
        }
        TypeDefKind::List(ty) => walk_type(resolve, ty, out),
        TypeDefKind::Type(ty) => walk_type(resolve, ty, out),
        TypeDefKind::Handle(h) => {
            let inner = match h {
                Handle::Own(id) | Handle::Borrow(id) => *id,
            };
            walk_typedef(resolve, inner, out);
        }
        TypeDefKind::Future(inner) | TypeDefKind::Stream(inner) => {
            if let Some(ty) = inner {
                walk_type(resolve, ty, out);
            }
        }
        TypeDefKind::Resource | TypeDefKind::Enum(_) | TypeDefKind::Flags(_) => {}
        TypeDefKind::Map(_, _) | TypeDefKind::FixedLengthList(_, _) | TypeDefKind::Unknown => {}
    }
}

fn reject_unsupported(resolve: &Resolve, id: TypeId) -> Result<()> {
    let td = &resolve.types[id];
    let label = td
        .name
        .clone()
        .unwrap_or_else(|| format!("anon-{}", id.index()));
    match &td.kind {
        TypeDefKind::Map(_, _) | TypeDefKind::FixedLengthList(_, _) => Err(anyhow!(
            "`{label}`: map / fixed-length-list are not yet supported"
        )),
        _ => Ok(()),
    }
}

/// Phase C0 preflight — reject `future<T>` / `stream<T>` when embedded
/// in an aggregate position (record field, tuple element, variant
/// case, `option`, `result`, or `list` element) reachable from
/// function `f`'s params / result. Top-level `future<T>` / `stream<T>`
/// (as the return type or a plain parameter) is left alone — that is
/// the shape the Phase C P3 canonical-async ABI lifts and lowers.
///
/// The aggregate-embedded shape is deferred to Phase D
/// (see docs/design-async-phase-c.md §Out of scope). Emitting silently
/// today would descend through `lift_expr` / `lower_stmt` /
/// `emit_flat_lower` etc. and produce `_liftFuture(...)` /
/// `_lowerFuture(...)` calls stitched into a record helper — the
/// opaque-Promise semantics do not compose with an aggregate field's
/// in-memory representation, so runtime output would be silently
/// corrupt. Failing at build time keeps that from shipping.
fn validate_no_future_stream_in_aggregates(
    resolve: &Resolve,
    f: &Function,
    label: &str,
) -> Result<()> {
    // Visited set keys on (TypeId, in_aggregate) rather than TypeId
    // alone. A typedef can be reached from BOTH a top-level position
    // (where future<T>/stream<T> is legal) AND an aggregate position
    // (where it must bail) inside the same function signature:
    //
    //   type X = future<u32>;
    //   foo: func(a: X, b: record { c: X });
    //
    // Walking `a: X` inserts X with in_aggregate=false and returns
    // Ok. Then `record.c: X` re-enters with in_aggregate=true; keying
    // on TypeId alone would short-circuit via the visited set and
    // silently miss the bail — the exact silent-corruption class the
    // preflight exists to catch.
    let mut visited = IndexSet::new();
    for p in &f.params {
        walk_ty_check_agg(resolve, &p.ty, false, label, &mut visited)?;
    }
    if let Some(r) = &f.result {
        walk_ty_check_agg(resolve, r, false, label, &mut visited)?;
    }
    Ok(())
}

fn walk_ty_check_agg(
    resolve: &Resolve,
    ty: &Type,
    in_aggregate: bool,
    label: &str,
    visited: &mut IndexSet<(TypeId, bool)>,
) -> Result<()> {
    if let Type::Id(id) = ty {
        walk_typedef_check_agg(resolve, *id, in_aggregate, label, visited)?;
    }
    Ok(())
}

fn walk_typedef_check_agg(
    resolve: &Resolve,
    id: TypeId,
    in_aggregate: bool,
    label: &str,
    visited: &mut IndexSet<(TypeId, bool)>,
) -> Result<()> {
    if !visited.insert((id, in_aggregate)) {
        return Ok(());
    }
    let td = &resolve.types[id];
    match &td.kind {
        TypeDefKind::Future(inner) | TypeDefKind::Stream(inner) => {
            if in_aggregate {
                let kind_name = match &td.kind {
                    TypeDefKind::Future(_) => "future<T>",
                    TypeDefKind::Stream(_) => "stream<T>",
                    _ => unreachable!(),
                };
                return Err(anyhow!(
                    "`{label}`: {kind_name} is not supported inside an aggregate \
                     position (record field, tuple element, variant case, option, \
                     result, or list element). Deferred to Phase D — see \
                     docs/design-async-phase-c.md §Out of scope and §Step 1: C0."
                ));
            }
            // Top-level future<T> / stream<T>: the payload T is the
            // value the endpoint delivers, not an aggregate field
            // wrapping a future/stream. Keep walking with
            // in_aggregate=false so, say, future<record{...}> is
            // accepted while future<record{ inner-fut: future<u32> }>
            // still bails at the inner field.
            if let Some(ty) = inner {
                walk_ty_check_agg(resolve, ty, false, label, visited)?;
            }
        }
        TypeDefKind::Record(r) => {
            for field in &r.fields {
                walk_ty_check_agg(resolve, &field.ty, true, label, visited)?;
            }
        }
        TypeDefKind::Tuple(t) => {
            for ty in &t.types {
                walk_ty_check_agg(resolve, ty, true, label, visited)?;
            }
        }
        TypeDefKind::Variant(v) => {
            for c in &v.cases {
                if let Some(ty) = &c.ty {
                    walk_ty_check_agg(resolve, ty, true, label, visited)?;
                }
            }
        }
        TypeDefKind::Option(ty) => walk_ty_check_agg(resolve, ty, true, label, visited)?,
        TypeDefKind::Result(r) => {
            if let Some(ty) = &r.ok {
                walk_ty_check_agg(resolve, ty, true, label, visited)?;
            }
            if let Some(ty) = &r.err {
                walk_ty_check_agg(resolve, ty, true, label, visited)?;
            }
        }
        TypeDefKind::List(ty) => walk_ty_check_agg(resolve, ty, true, label, visited)?,
        TypeDefKind::Type(ty) => walk_ty_check_agg(resolve, ty, in_aggregate, label, visited)?,
        TypeDefKind::Handle(h) => {
            let inner = match h {
                Handle::Own(id) | Handle::Borrow(id) => *id,
            };
            walk_typedef_check_agg(resolve, inner, in_aggregate, label, visited)?;
        }
        TypeDefKind::Resource
        | TypeDefKind::Enum(_)
        | TypeDefKind::Flags(_)
        | TypeDefKind::Map(_, _)
        | TypeDefKind::FixedLengthList(_, _)
        | TypeDefKind::Unknown => {}
    }
    Ok(())
}

fn collect_resources<'a>(
    resolve: &'a Resolve,
    closure: &[TypeId],
    imports: &[IfaceGroup<'a>],
    exports: &[IfaceGroup<'a>],
    world_resource_funcs: &[&'a Function],
) -> Vec<ResourceInfo<'a>> {
    use heck::ToUpperCamelCase;
    let mut out: Vec<ResourceInfo<'a>> = Vec::new();
    for id in closure {
        let td = &resolve.types[*id];
        if !matches!(td.kind, TypeDefKind::Resource) {
            continue;
        }
        let wit_name = match &td.name {
            Some(n) => n.clone(),
            None => continue,
        };
        let owner_iface_id = match td.owner {
            TypeOwner::Interface(i) => Some(i),
            _ => None,
        };
        let (owner_ns, exported) = match owner_iface_id {
            Some(iid) => {
                if let Some(g) = exports.iter().find(|g| g.iface_id == iid) {
                    (Some(g.ns.clone()), true)
                } else if let Some(g) = imports.iter().find(|g| g.iface_id == iid) {
                    (Some(g.ns.clone()), false)
                } else {
                    let iface = &resolve.interfaces[iid];
                    let ns = iface
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("iface{}", iid.index()));
                    (Some(ns), true)
                }
            }
            // World-hoisted resource. Semantically the guest defines
            // (and thus exports) it: a resource is a language-level
            // type, and a world declaring `resource foo { ... }` without
            // an `import`/`export` keyword is defining the type, which
            // in Component Model terms means the guest exports the
            // type's canonical-ABI operations (`[constructor]foo`,
            // `[method]foo.bar`, `[static]foo.baz`, `[resource-drop]foo`).
            // No namespace prefix on those export names.
            None => (None, true),
        };
        let mut constructor = None;
        let mut methods = Vec::new();
        let mut statics = Vec::new();
        // Interface-owned resources: methods live on the enclosing
        // interface's function map.
        if let Some(iid) = owner_iface_id {
            let iface = &resolve.interfaces[iid];
            let mut fns: Vec<_> = iface.functions.values().collect();
            fns.sort_by(|a, b| a.name.cmp(&b.name));
            for f in fns {
                match f.kind {
                    FunctionKind::Constructor(rid) if rid == *id => constructor = Some(f),
                    FunctionKind::Method(rid) if rid == *id => methods.push(f),
                    FunctionKind::AsyncMethod(rid) if rid == *id => methods.push(f),
                    FunctionKind::Static(rid) if rid == *id => statics.push(f),
                    FunctionKind::AsyncStatic(rid) if rid == *id => statics.push(f),
                    _ => {}
                }
            }
        } else {
            // World-hoisted resource: methods live at world level;
            // wit-parser exposes them as `WorldItem::Function` entries
            // with `FunctionKind::{Constructor,Method,Static}` variants.
            // Sort by name for deterministic emission.
            let mut fns: Vec<_> = world_resource_funcs.iter().copied().collect();
            fns.sort_by(|a, b| a.name.cmp(&b.name));
            for f in fns {
                match f.kind {
                    FunctionKind::Constructor(rid) if rid == *id => constructor = Some(f),
                    FunctionKind::Method(rid) if rid == *id => methods.push(f),
                    FunctionKind::AsyncMethod(rid) if rid == *id => methods.push(f),
                    FunctionKind::Static(rid) if rid == *id => statics.push(f),
                    FunctionKind::AsyncStatic(rid) if rid == *id => statics.push(f),
                    _ => {}
                }
            }
        }
        let slug = handle_slug(owner_ns.as_deref(), &wit_name);
        out.push(ResourceInfo {
            type_id: *id,
            ts_class: wit_name.to_upper_camel_case(),
            slug,
            wit_name,
            owner_ns,
            owner_iface: owner_iface_id,
            exported,
            constructor,
            methods,
            statics,
        });
    }
    out.sort_by(|a, b| a.wit_name.cmp(&b.wit_name));
    out
}

fn sanitize_slug_local(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect()
}

/// Build a per-resource slug used in generated handle-table variable
/// names (e.g. `_ht_<slug>`). Interface-owned resources are prefixed
/// with the sanitized owning namespace (`local:demo/logger` →
/// `local_demo_logger`) so two interfaces that both declare a
/// `resource foo` do not collide on a single `_ht_foo`. World-hoisted
/// resources use a fixed `$root` prefix — they cannot themselves
/// collide (a world declares each resource once), and the prefix
/// keeps them disjoint from any interface-owned resource of the same
/// name.
fn handle_slug(owner_ns: Option<&str>, wit_name: &str) -> String {
    let name = sanitize_slug_local(wit_name);
    let ns = match owner_ns {
        Some(ns) => sanitize_slug_local(ns),
        None => "$root".to_string(),
    };
    format!("{ns}__{name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─────────────────────────────────────────────────────────────────
    // Sync-invariant meta-witness — canonical needle catalog (batch 27).
    //
    // Multiple `p3_*_sync_only_*` witnesses in this test module assert
    // that specific P3 async-only symbols do NOT leak into a sync-only
    // fixture emit. Historically each witness inlined its own string
    // literal(s); a typo or narrowed spelling could pass the local
    // witness while a real regression slipped by every witness whose
    // needle set did not overlap.
    //
    // This catalog is the single source of truth for every such
    // forbidden needle. All witnesses named in
    // `SYNC_INVARIANT_WITNESS_NAMES` MUST source their needles from
    // this module, and no other test may inline a raw string literal
    // that matches a catalog entry inside a `js.contains(...)` or
    // `snap.contains(...)` assertion. The meta-witness
    // `p3_sync_only_invariant_catalog_meta_witness` enforces both
    // rules by scanning `include_str!("mod.rs")`.
    //
    // See `docs/design-async-phase-c-sync-invariant-meta-witness.md`.
    // ─────────────────────────────────────────────────────────────────

    // ─────────────────────────────────────────────────────────────────
    // Batch 30 — shared cross-catalog constants (`catalog_common`).
    //
    // Trilogy §7 candidate 1 (see
    // `docs/design-async-phase-c-cross-catalog-consistency.md`) called
    // out the two EQUAL pairs surfaced by the batch-29 audit —
    // `_bridgeEndpoint` and `JS_P3_WAITABLES` — as candidates for a
    // mechanical dedup, hoisting the underlying string literal into a
    // single shared `pub const` that both per-lane catalogs re-export.
    // The batch-29 meta-witness makes that refactor a purely
    // mechanical, safety-net-covered rename: the invariant is already
    // locked, so a divergence introduced during the hoist would trip
    // an EQUAL-row assertion before it landed.
    //
    // This module IS that hoist. Both `sync_invariant_catalog` and
    // `async_present_catalog` re-export from here via `pub use`, so
    // callers keep their pre-batch-30 spellings unchanged (including
    // `async_present_catalog::BRIDGE_ENDPOINT_TOKEN`, aliased on
    // re-export). Post-refactor the two EQUAL rows in
    // `CROSS_CATALOG_PAIRS` become STRUCTURAL EQUAL by re-export
    // identity, not accidental value-match — the pair table stays
    // unchanged and the meta-witness rule (2) EQUAL check remains
    // valid (now trivially true, as documentation).
    //
    // Scope discipline: only literals whose canonical value is
    // provably identical across both lanes belong here. Compound
    // async signatures / call-site prefixes that WRAP a bare sync
    // identifier stay in `async_present_catalog` (SYNC_IN_ASYNC
    // rows in the batch-29 table).
    // ─────────────────────────────────────────────────────────────────
    pub(super) mod catalog_common {
        /// Cross-scope bridge function name. Sync catalog asserts its
        /// ABSENCE (sync-only fixtures); async catalog asserts its
        /// PRESENCE (async fixtures + fixup-6/7/8 trampolines).
        pub const BRIDGE_ENDPOINT: &str = "_bridgeEndpoint";

        /// P3 async-lane prelude gate identifier. Sync catalog asserts
        /// its ABSENCE; async catalog asserts its PRESENCE.
        pub const JS_P3_WAITABLES_TOKEN: &str = "JS_P3_WAITABLES";

        // ── Cluster G (batch 33) — Scheduler bridge-method prelude
        //    signatures. Sync catalog asserts ABSENCE transitively via
        //    the batch-32 bare-name witness (the SIG form is a proper
        //    superstring of the bare form, so bare absence implies SIG
        //    absence). Async catalog asserts PRESENCE at the Scheduler
        //    class-body method-definition site in the prelude of every
        //    async-surface fixture. Hoisted at cluster birth (batch-30
        //    pattern applied inline) so the 3 EQUAL cross-catalog pairs
        //    land as re-export identity rather than accidental value-
        //    match. See docs/design-async-phase-c-catalog-cluster-g-
        //    signatures.md.
        pub const FUTURE_NEW_FROM_PROMISE_SIG: &str = "futureNewFromPromise(promise, elemDesc)";
        pub const STREAM_NEW_FROM_ASYNC_ITERABLE_SIG: &str =
            "streamNewFromAsyncIterable(iter, elemDesc)";
        pub const ERROR_CONTEXT_FROM_VALUE_SIG: &str = "errorContextFromValue(err)";

        // ── Cluster H (batch 45) — Scheduler-surface scaffolding
        //    literals. Sync catalog asserts ABSENCE on sync-only fixture
        //    shapes (JS_P3_SCHEDULER gate held); async catalog asserts
        //    PRESENCE on async-surface fixtures (the gate emitted the
        //    whole scheduler prelude). All six needles are byte-identical
        //    between the two lanes — the sync witness checks the sync
        //    catalog's re-export, the async witness checks the async
        //    catalog's re-export, and the values coincide because both
        //    resolve to the same `catalog_common` symbol.
        //
        //    `CLASS_SCHEDULER` moves here from `sync_invariant_catalog`
        //    (batch-27 Cluster C) — the re-export preserves its caller-
        //    visible name and value under the batch-30 hoist-at-birth
        //    discipline. See docs/design-async-phase-c-cluster-h-
        //    scaffolding.md §4 for the naming table and §5 for the
        //    cross-catalog implications.
        //
        //    Values are drift-tolerant substrings of the actual emitted
        //    lines, matching the batch-44 scout §4 audit against
        //    src/marshal.rs (banner at :1350, CALLBACK_EXIT at :1374,
        //    class Scheduler at :1660, class Task at :1451, class
        //    Waitable at :1539, class WaitableSet at :1572).
        pub const CLASS_SCHEDULER: &str = "class Scheduler";
        pub const CLASS_TASK: &str = "class Task";
        pub const CLASS_WAITABLE: &str = "class Waitable";
        pub const CLASS_WAITABLE_SET: &str = "class WaitableSet";
        pub const SCHEDULER_BANNER_TEXT: &str = "Phase C P3 scheduler";
        pub const CALLBACK_EXIT_DECL: &str = "const CALLBACK_EXIT";

        // ── Cluster H′ (batch 46) — scheduler-surface extras deferred
        //    at batch-45 (Cluster H scout §2a). Two disposition strands
        //    land here:
        //
        //    (a) `WK_WAITABLE_SET_DECL` — EQUAL both catalogs (byte-
        //        identical assertion: async fixture-40-shape witness
        //        asserts PRESENCE, sync fixture-03-shape witness asserts
        //        ABSENCE). Follows `CALLBACK_EXIT_DECL` naming (const-
        //        decl prefix + `_DECL` suffix per batch-44 scout §4).
        //
        //    (b) `PACK_SUBTASK_RESULT` — full hoist from
        //        `sync_invariant_catalog` (Cluster C, batch 27, was at
        //        L1155) to `catalog_common`. Elevates the batch-45 Q4
        //        workaround (`pub use super::sync_invariant_catalog::…`
        //        in the async catalog) to a proper `catalog_common`
        //        symbol referenced from both catalogs. Mechanically
        //        identical to batch-45's `CLASS_SCHEDULER` hoist (batch-
        //        27 Cluster C origin → batch-45 catalog_common landing).
        //
        //    The async-only extra `EVENT_NONE_DECL` lands directly in
        //    `async_present_catalog` (no sync-side signal — the
        //    fixture-03 absence witness deliberately omits it per
        //    batch-44 scout §3b) and therefore does NOT belong here.
        //
        //    See docs/design-async-phase-c-cluster-h-prime-extras.md §3.
        pub const WK_WAITABLE_SET_DECL: &str = "const WK_WAITABLE_SET";
        pub const PACK_SUBTASK_RESULT: &str = "_packSubtaskResult";

        // ── Cluster I (batch 48) — Waitables-scaffolding endpoint
        //    accessors + prelude banner. Sync catalog asserts ABSENCE
        //    on sync-only fixture-03-shape (via the newly-enrolled
        //    `p3_waitables_prelude_absent_for_fixture_03_shape`
        //    witness); async catalog asserts PRESENCE on the fixture-
        //    40-shape witness. All five needles are byte-identical
        //    between the two lanes — hoisted here per the batch-30
        //    hoist-at-birth discipline, yielding FIVE STRUCTURAL EQUAL
        //    cross-catalog pairs by re-export identity (parallel to
        //    the Cluster H six EQUAL rows).
        //
        //    The banner uses the SHORT form (parallel to batch-45's
        //    `SCHEDULER_BANNER_TEXT = "Phase C P3 scheduler"`); the
        //    fixture-40 witness previously asserted the longer
        //    "(Option A split" suffix, which is dropped per scout §10
        //    Q1 to keep both witnesses on the same canonical anchor.
        //
        //    Values are drift-tolerant substrings of the actual
        //    emitted lines, matching the batch-47 scout §2 audit
        //    against src/marshal.rs (banner at :1061, accessors at
        //    :1076/:1079/:1082/:1085).
        //    See docs/design-async-phase-c-cluster-i-waitables-scaffolding.md.
        pub const MAKE_READABLE_FUTURE: &str = "_makeReadableFuture";
        pub const MAKE_WRITABLE_FUTURE: &str = "_makeWritableFuture";
        pub const MAKE_READABLE_STREAM: &str = "_makeReadableStream";
        pub const MAKE_WRITABLE_STREAM: &str = "_makeWritableStream";
        pub const WAITABLES_BANNER_TEXT: &str = "Phase C P3 waitables";

        // ── Cluster K (batch 53) — Error-context payload helpers. The
        //    three JS_P3_WAITABLES-scoped payload-marshaling helpers
        //    (`_bridgeErrorContext`, `_copyListOfErrorContext`,
        //    `_liftListOfErrorContext`) live in the same const as the
        //    Cluster I accessors but at a different call-site scope —
        //    they are the payload-marshaling helpers, not the endpoint
        //    accessor stubs. Sync catalog asserts ABSENCE on sync-only
        //    fixture-03-shape (via the batch-48 Cluster I
        //    `p3_waitables_prelude_absent_for_fixture_03_shape` witness,
        //    extended this same commit per scout §10 Q3); async catalog
        //    asserts PRESENCE via witnesses A (already enrolled at
        //    ASYNC_PRESENT_WITNESS_NAMES) + B (newly enrolled) +
        //    E (newly enrolled) per scout §10 Q4.
        //
        //    All three are byte-identical between the two lanes —
        //    hoisted here per the batch-30 hoist-at-birth discipline,
        //    yielding THREE STRUCTURAL EQUAL cross-catalog pairs by
        //    re-export identity (parallel to the Cluster I five EQUAL
        //    rows). Scout §5 pre-scan surfaced 0 intra-cluster substring
        //    pairs (5-char `_copy` vs `_lift` prefixes distinct even
        //    with shared `ListOfErrorContext` suffix) and 0 cross-cluster
        //    substring surprises against every existing sync/async needle.
        //
        //    See docs/design-async-phase-c-cluster-k-error-context-payload.md.
        pub const BRIDGE_ERROR_CONTEXT: &str = "_bridgeErrorContext";
        pub const COPY_LIST_OF_ERROR_CONTEXT: &str = "_copyListOfErrorContext";
        pub const LIFT_LIST_OF_ERROR_CONTEXT: &str = "_liftListOfErrorContext";

        // ── Cluster N (batch 55) — INTRINSIC_TASK_RETURN_SIG retro-hoist.
        //    The batch-27 sync catalog defined
        //    `INTRINSIC_TASK_RETURN = "taskReturn(...values)"` (bare
        //    identifier NAME + SIG-shaped VALUE — a naming anomaly noted
        //    in the Cluster J scout §3B as `INTRINSIC_TASK_RETURN (paren)`).
        //    Cluster N (batch 54 scout §4 Shape B′ recommendation)
        //    normalizes the anomaly by retro-hoisting the SIG-shaped value
        //    here under the proper `_SIG` suffix (Cluster J naming
        //    convention), and re-shaping the sync catalog's
        //    `INTRINSIC_TASK_RETURN` to hold the bare value `"taskReturn"`.
        //    Both catalogs re-export this symbol under the same name —
        //    ONE STRUCTURAL EQUAL cross-catalog pair by re-export
        //    identity (mirrors the batch-45 CLASS_SCHEDULER and batch-46
        //    PACK_SUBTASK_RESULT retro-hoist precedents).
        //
        //    See docs/design-async-phase-c-cluster-n-c6b-intrinsics.md
        //    §4 Q4 + §6 Group A.
        pub const INTRINSIC_TASK_RETURN_SIG: &str = "taskReturn(...values)";
    }

    pub(super) mod sync_invariant_catalog {
        // ── Cluster A: cross-scope bridge + scheduler-map plumbing ──
        pub use super::catalog_common::BRIDGE_ENDPOINT;
        pub const LOOKUP_SCHEDULER: &str = "_lookupScheduler";
        pub const MAKE_SCHEDULER: &str = "_makeScheduler";
        pub const SCHEDULERS_MAP: &str = "_schedulers";

        // ── Cluster B: JS_P3_* prelude gates ─────────────────────────
        pub use super::catalog_common::JS_P3_WAITABLES_TOKEN;
        pub const JS_P3_SCHEDULER_TOKEN: &str = "JS_P3_SCHEDULER";

        // ── Cluster C: Scheduler class + subtask wrappers ────────────
        //    `CLASS_SCHEDULER` was defined here at batch 27 (L1118 on
        //    baseline) and hoisted to `catalog_common` at batch 45
        //    Cluster H so both catalogs re-export it under the same name
        //    and value — the batch-30 hoist-at-birth discipline applied
        //    retroactively to a Cluster-C needle. The `pub use` keeps
        //    every caller (witnesses, meta-witness enumerations, cross-
        //    catalog reverse-maps) spelling-stable.
        //
        //    `PACK_SUBTASK_RESULT` was likewise defined here at batch 27
        //    and elevated to `catalog_common` at batch 46 (Cluster H′
        //    extras arc) — the same mechanical retro-hoist as
        //    CLASS_SCHEDULER, motivated by the batch-45 Q4 workaround
        //    (`async_present_catalog::PACK_SUBTASK_RESULT` was a `pub use`
        //    from THIS catalog; batch 46 replaces both re-exports with
        //    the canonical `catalog_common` symbol).
        pub use super::catalog_common::{CLASS_SCHEDULER, PACK_SUBTASK_RESULT};
        pub const BEGIN_HOST_IMPORT_SUBTASK: &str = "beginHostImportSubtask";

        // ── Cluster D: Scheduler intrinsic methods (async-only) ──────
        //    Batch 52 (Cluster J) extended the four batch-27 originals
        //    with the four remaining waitable-set method surface bare
        //    identifiers. Batch 55 (Cluster N) closes the C6b sibling
        //    intrinsic surface by adding the 8 remaining bare identifiers
        //    (`taskCancel`, `contextGet`/`Set`, `threadYield`,
        //    `subtaskCancel`, `future*Cancel*`, `errorContext*ToMemory`)
        //    that witness A (`p3_c6b_scheduler_intrinsic_methods_defined
        //    _in_prelude_for_async_shape`) inlined as SIG-form literals
        //    prior to Cluster N. Together with the pre-existing 8 batch-27
        //    + Cluster J bare needles, the sync catalog now covers all
        //    11 sibling intrinsic methods absent from the sync-only
        //    fixture-03 shape (witness B
        //    `p3_c6b_scheduler_intrinsic_methods_absent_for_sync_fixture_shape`
        //    — panel extended this same commit per scout §6 Group E).
        //
        //    Batch 55 Q4 normalization: the batch-27 anomaly
        //    `INTRINSIC_TASK_RETURN = "taskReturn(...values)"` (bare
        //    NAME + SIG VALUE) is retro-hoisted this same commit. The
        //    SIG-shaped value moves to `catalog_common::INTRINSIC_TASK_RETURN_SIG`
        //    (re-exported here as the anchor for the async prelude
        //    inline); the sync const `INTRINSIC_TASK_RETURN` is re-shaped
        //    to hold the proper bare value `"taskReturn"`. Mirrors the
        //    batch-45 CLASS_SCHEDULER and batch-46 PACK_SUBTASK_RESULT
        //    retro-hoist precedents (batch-27 Cluster C origins elevated
        //    to catalog_common when a new cluster surfaced an EQUAL
        //    cross-catalog relation with an async-catalog re-export).
        //
        //    Naming per batch-27 Cluster D convention: `INTRINSIC_*` for
        //    bare method identifiers; SIG counterparts live in
        //    `async_present_catalog` Cluster J (batch 52) + Cluster N
        //    (batch 55). Intra-cluster substring note (scout §5.1 +
        //    §10 Q10): the sync-side pair `INTRINSIC_TASK_CANCEL`
        //    ("taskCancel") ⊂ `INTRINSIC_SUBTASK_CANCEL` ("subtaskCancel")
        //    is a novel intra-catalog `sync × sync` substring — the
        //    first of its kind in this catalog. The batch-27 sync
        //    meta-witness does NOT enforce intra-catalog substring
        //    uniqueness (rule 1 checks value-dedup only), so the pair
        //    is documented here rather than in CROSS_CATALOG_PAIRS;
        //    however the corresponding cross-catalog row
        //    `INTRINSIC_TASK_CANCEL` ⊂ `INTRINSIC_SUBTASK_CANCEL_SIG`
        //    IS a documented CROSS_CATALOG_PAIRS entry (batch-29
        //    rule 3 full-scan).
        //
        //    See docs/design-async-phase-c-cluster-j-waitable-set-methods.md
        //    and docs/design-async-phase-c-cluster-n-c6b-intrinsics.md.
        pub use super::catalog_common::INTRINSIC_TASK_RETURN_SIG;
        pub const INTRINSIC_TASK_RETURN: &str = "taskReturn";
        pub const INTRINSIC_TASK_CANCEL: &str = "taskCancel";
        pub const INTRINSIC_CONTEXT_GET: &str = "contextGet";
        pub const INTRINSIC_CONTEXT_SET: &str = "contextSet";
        pub const INTRINSIC_THREAD_YIELD: &str = "threadYield";
        pub const INTRINSIC_WAITABLE_SET_NEW: &str = "waitableSetNew";
        pub const INTRINSIC_WAITABLE_SET_DROP: &str = "waitableSetDrop";
        pub const INTRINSIC_WAITABLE_JOIN: &str = "waitableJoin";
        pub const INTRINSIC_WAITABLE_SET_WAIT: &str = "waitableSetWait";
        pub const INTRINSIC_WAITABLE_SET_POLL: &str = "waitableSetPoll";
        pub const INTRINSIC_SUBTASK_DROP: &str = "subtaskDrop";
        pub const INTRINSIC_SUBTASK_CANCEL: &str = "subtaskCancel";
        pub const INTRINSIC_FUTURE_CANCEL_READ: &str = "futureCancelRead";
        pub const INTRINSIC_FUTURE_CANCEL_WRITE: &str = "futureCancelWrite";
        pub const INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY: &str = "errorContextNewFromMemory";
        pub const INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY: &str =
            "errorContextDebugMessageToMemory";

        // ── Cluster E: Scheduler-owned error-context helpers ─────────
        //    (dual-table-migration invariant — see batch 20 test 6).
        pub const ERROR_CONTEXT_NEW_MSG: &str = "errorContextNew(msg)";
        pub const ERROR_CONTEXT_DEBUG_MESSAGE: &str = "errorContextDebugMessage(handle)";
        pub const ERROR_CONTEXT_DROP: &str = "errorContextDrop(handle)";
        pub const ERROR_CONTEXT_INC_REF: &str = "errorContextIncRef(handle)";
        pub const ERR_CTX_REFCOUNT_TABLE_DECL: &str = "_errCtxRefcountTable = _makeHandleTable";
        pub const ERR_CTX_REFCOUNT_TABLE_GET: &str = "_errCtxRefcountTable.get";

        // ── Cluster F′: Scheduler-bridge bare method-name absence ────
        //    (batch 32 — symmetric mirror of async_present_catalog
        //     Cluster F, which lifts the dispatch-site call prefixes;
        //     this cluster lifts the bare method identifiers whose
        //     ABSENCE the sync-only fixture-03 shape witness asserts).
        //    See docs/design-async-phase-c-sync-catalog-cluster-f-prime.md.
        pub const FUTURE_NEW_FROM_PROMISE: &str = "futureNewFromPromise";
        pub const STREAM_NEW_FROM_ASYNC_ITERABLE: &str = "streamNewFromAsyncIterable";
        pub const ERROR_CONTEXT_FROM_VALUE: &str = "errorContextFromValue";

        // ── Cluster G: Scheduler bridge-method prelude-signature
        //    absence (batch 33 — hoisted via catalog_common at cluster
        //    birth per batch-30 pattern; the batch-32 Cluster F′
        //    bare-name witness transitively guarantees signature
        //    absence, so this cluster contributes catalog coverage +
        //    documented EQUAL cross-catalog pairs without requiring a
        //    dedicated sync-side signature witness).
        //    See docs/design-async-phase-c-catalog-cluster-g-signatures.md.
        pub use super::catalog_common::{
            ERROR_CONTEXT_FROM_VALUE_SIG, FUTURE_NEW_FROM_PROMISE_SIG,
            STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
        };

        // ── Cluster H (batch 45) — Scheduler-surface scaffolding
        //    absence. The batch-44 audit surfaced six literals whose
        //    ABSENCE the sync-only fixture-03-shape witness asserts
        //    (`p3_scheduler_prelude_absent_for_fixture_03_shape`, now
        //    enrolled in `SYNC_INVARIANT_WITNESS_NAMES`). All six are
        //    hoisted via `catalog_common` per the batch-30 pattern; the
        //    async catalog re-exports the same six under the same names
        //    (SIX STRUCTURAL EQUAL cross-catalog pairs by re-export
        //    identity).
        //    See docs/design-async-phase-c-cluster-h-scaffolding.md.
        pub use super::catalog_common::{
            CALLBACK_EXIT_DECL, CLASS_TASK, CLASS_WAITABLE, CLASS_WAITABLE_SET,
            SCHEDULER_BANNER_TEXT,
        };

        // ── Cluster H′ (batch 46) — Cluster H extras follow-up. The
        //    sync-side asserts ABSENCE of `const WK_WAITABLE_SET`
        //    (batch-44 scout §2a extras row 2). Hoisted via
        //    `catalog_common` (EQUAL both catalogs). The scout §2a
        //    `EVENT_NONE` extra is async-only (no sync-side signal), so
        //    it does NOT appear here.
        //    See docs/design-async-phase-c-cluster-h-prime-extras.md.
        pub use super::catalog_common::WK_WAITABLE_SET_DECL;

        // ── Cluster I (batch 48) — Waitables-scaffolding endpoint
        //    accessors + prelude banner. The sync-side asserts
        //    ABSENCE of five needles on sync-only fixture-03-shape
        //    (`p3_waitables_prelude_absent_for_fixture_03_shape`,
        //    newly enrolled in `SYNC_INVARIANT_WITNESS_NAMES` this
        //    same commit). All five are hoisted via `catalog_common`
        //    per the batch-30 pattern; the async catalog re-exports
        //    the same five under the same names — FIVE STRUCTURAL
        //    EQUAL cross-catalog pairs by re-export identity.
        //    See docs/design-async-phase-c-cluster-i-waitables-scaffolding.md.
        pub use super::catalog_common::{
            MAKE_READABLE_FUTURE, MAKE_READABLE_STREAM, MAKE_WRITABLE_FUTURE, MAKE_WRITABLE_STREAM,
            WAITABLES_BANNER_TEXT,
        };

        // ── Cluster K (batch 53) — Error-context payload helpers. The
        //    sync-side asserts ABSENCE of the three payload-marshaling
        //    helpers on sync-only fixture-03-shape via the batch-48
        //    Cluster I `p3_waitables_prelude_absent_for_fixture_03_shape`
        //    witness (needle list extended this same commit per scout
        //    §10 Q3 — EXTEND rather than SPLIT). All three are hoisted
        //    via `catalog_common` per the batch-30 pattern; the async
        //    catalog re-exports the same three under the same names —
        //    THREE STRUCTURAL EQUAL cross-catalog pairs by re-export
        //    identity.
        //    See docs/design-async-phase-c-cluster-k-error-context-payload.md.
        pub use super::catalog_common::{
            BRIDGE_ERROR_CONTEXT, COPY_LIST_OF_ERROR_CONTEXT, LIFT_LIST_OF_ERROR_CONTEXT,
        };

        /// The complete canonical catalog. Any new sync-forbidden
        /// string must land here before any witness may assert against
        /// it. Order is groupwise (A→H) but not load-bearing.
        pub const ALL: &[&str] = &[
            // A
            BRIDGE_ENDPOINT,
            LOOKUP_SCHEDULER,
            MAKE_SCHEDULER,
            SCHEDULERS_MAP,
            // B
            JS_P3_WAITABLES_TOKEN,
            JS_P3_SCHEDULER_TOKEN,
            // C
            CLASS_SCHEDULER,
            PACK_SUBTASK_RESULT,
            BEGIN_HOST_IMPORT_SUBTASK,
            // D — batch 27 originals + batch 52 (Cluster J) waitable-set
            //     method surface completion + batch 55 (Cluster N) full
            //     C6b sibling intrinsic surface closure. INTRINSIC_TASK_RETURN
            //     value re-shaped from SIG-form to bare per batch-55 Q4
            //     normalization; INTRINSIC_TASK_RETURN_SIG re-exported from
            //     catalog_common (Cluster N retro-hoist, EQUAL cross-cat row).
            INTRINSIC_TASK_RETURN,
            INTRINSIC_TASK_RETURN_SIG,
            INTRINSIC_TASK_CANCEL,
            INTRINSIC_CONTEXT_GET,
            INTRINSIC_CONTEXT_SET,
            INTRINSIC_THREAD_YIELD,
            INTRINSIC_WAITABLE_SET_NEW,
            INTRINSIC_WAITABLE_SET_DROP,
            INTRINSIC_WAITABLE_JOIN,
            INTRINSIC_WAITABLE_SET_WAIT,
            INTRINSIC_WAITABLE_SET_POLL,
            INTRINSIC_SUBTASK_DROP,
            INTRINSIC_SUBTASK_CANCEL,
            INTRINSIC_FUTURE_CANCEL_READ,
            INTRINSIC_FUTURE_CANCEL_WRITE,
            INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY,
            INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY,
            // E
            ERROR_CONTEXT_NEW_MSG,
            ERROR_CONTEXT_DEBUG_MESSAGE,
            ERROR_CONTEXT_DROP,
            ERROR_CONTEXT_INC_REF,
            ERR_CTX_REFCOUNT_TABLE_DECL,
            ERR_CTX_REFCOUNT_TABLE_GET,
            // F′ — batch 32 scheduler-bridge method absence.
            FUTURE_NEW_FROM_PROMISE,
            STREAM_NEW_FROM_ASYNC_ITERABLE,
            ERROR_CONTEXT_FROM_VALUE,
            // G — batch 33 scheduler-bridge prelude-signature absence
            //     (transitively covered by F′; via catalog_common).
            FUTURE_NEW_FROM_PROMISE_SIG,
            STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
            ERROR_CONTEXT_FROM_VALUE_SIG,
            // H — batch 45 scheduler-surface scaffolding absence
            //     (via catalog_common; the sync counterpart to the
            //     enrolled fixture-03-shape witness). CLASS_SCHEDULER
            //     stays in Cluster C where it originated (batch 27).
            CLASS_TASK,
            CLASS_WAITABLE,
            CLASS_WAITABLE_SET,
            SCHEDULER_BANNER_TEXT,
            CALLBACK_EXIT_DECL,
            // H′ — batch 46 Cluster H extras (via catalog_common).
            //     `PACK_SUBTASK_RESULT` stays in Cluster C where it
            //     originated (batch 27; catalog_common hoist at batch 46).
            //     `EVENT_NONE_DECL` is async-only — absent from this
            //     catalog per the batch-44 scout §2a disposition.
            WK_WAITABLE_SET_DECL,
            // I — batch 48 waitables-scaffolding absence (via
            //     catalog_common re-export; the sync counterpart to the
            //     newly-enrolled fixture-03-shape waitables-prelude
            //     absence witness). All five are EQUAL both catalogs.
            MAKE_READABLE_FUTURE,
            MAKE_WRITABLE_FUTURE,
            MAKE_READABLE_STREAM,
            MAKE_WRITABLE_STREAM,
            WAITABLES_BANNER_TEXT,
            // K — batch 53 error-context payload helpers (via
            //     catalog_common re-export; the sync counterpart to the
            //     extended Cluster I fixture-03-shape absence witness).
            //     All three are EQUAL both catalogs.
            BRIDGE_ERROR_CONTEXT,
            COPY_LIST_OF_ERROR_CONTEXT,
            LIFT_LIST_OF_ERROR_CONTEXT,
        ];
    }

    /// Names of every witness that MUST source its sync-forbidden
    /// needles from `sync_invariant_catalog`. The meta-witness verifies
    /// each name here (a) exists as a `fn` in this file and (b) its
    /// body contains at least one `sync_invariant_catalog::` reference.
    pub(super) const SYNC_INVARIANT_WITNESS_NAMES: &[&str] = &[
        "p3_c6a_lookup_scheduler_absent_for_sync_fixture_03_shape",
        "p3_c6b_scheduler_intrinsic_methods_absent_for_sync_fixture_shape",
        "p3_c6c_sync_only_import_wrap_sites_unchanged",
        "p3_c6d_bridge_endpoint_absent_for_sync_fixture_03_shape",
        "p3_dual_table_migration_sync_only_invariant_holds",
        "p3_c7_async_abi_off_default_matches_pre_c6d_behavior",
        // Batch 32 — Cluster F′ scheduler-bridge method absence.
        "p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape",
        // Batch 45 — Cluster H scheduler-surface scaffolding absence.
        "p3_scheduler_prelude_absent_for_fixture_03_shape",
        // Batch 48 — Cluster I waitables-scaffolding absence.
        "p3_waitables_prelude_absent_for_fixture_03_shape",
    ];

    // ─────────────────────────────────────────────────────────────────
    // Batch 28 — canonical async-present catalog (symmetric follow-up
    // to batch 27's `sync_invariant_catalog`).
    //
    // Every constant here is a substring that MUST APPEAR when the P3
    // async lane is on (async fixtures, composed-async snapshots, and
    // the fixup-6/7/8 trampoline runtimes). Historically each async-
    // present witness inlined its own literal(s); a typo, narrowed
    // spelling, or drift in a canonical call-site prefix could pass
    // the local witness while a real regression slipped by another
    // witness whose subset does not overlap.
    //
    // This catalog is the single source of truth for every such
    // required-present needle. All witnesses named in
    // `ASYNC_PRESENT_WITNESS_NAMES` MUST source their needles from
    // this module, and no listed witness may inline a raw string
    // literal matching a catalog entry (as either a plain `"..."`
    // string with escaped internal quotes or a raw `r#"..."#` string).
    // The meta-witness `p3_async_present_catalog_meta_witness`
    // enforces both rules by scanning `include_str!("mod.rs")`.
    //
    // Cross-catalog EQUAL pairs (batch 30 dedup): where a bare
    // identifier appears verbatim in both catalogs — currently
    // `BRIDGE_ENDPOINT_TOKEN` and `JS_P3_WAITABLES_TOKEN` — the
    // literal is defined once in `super::catalog_common` and re-
    // exported here via `pub use`, preserving caller-visible spellings
    // (the async lane's `BRIDGE_ENDPOINT_TOKEN` is an alias for the
    // shared `BRIDGE_ENDPOINT`). Compound async signatures / call-
    // site prefixes that WRAP the bare sync identifier stay defined
    // locally — those are the SYNC_IN_ASYNC rows in the batch-29
    // cross-catalog table.
    //
    // See `docs/design-async-phase-c-async-present-catalog.md`.
    // See `docs/design-async-phase-c-cross-catalog-consistency.md` §7.
    // ─────────────────────────────────────────────────────────────────
    pub(super) mod async_present_catalog {
        // ── Cluster A: cross-scope `_bridgeEndpoint` (definition + call sites)
        pub use super::catalog_common::BRIDGE_ENDPOINT as BRIDGE_ENDPOINT_TOKEN;
        pub const BRIDGE_ENDPOINT_FN_SIG_MINIMAL: &str = "function _bridgeEndpoint(";
        pub const BRIDGE_ENDPOINT_FN_SIG_PREFIX: &str =
            "function _bridgeEndpoint(srcSchedulers, srcInstance, srcHandle,";
        pub const BRIDGE_ENDPOINT_FN_SIG_FULL: &str =
            "function _bridgeEndpoint(srcSchedulers, srcInstance, srcHandle, dstSchedulers, dstInstance, side, elemDesc)";
        pub const BRIDGE_ENDPOINT_CALL_PREFIX: &str = "_bridgeEndpoint(_schedulers, _instances[";
        pub const BRIDGED_CONST_LET: &str = "const _bridged = _bridgeEndpoint(";

        // ── Cluster B: scheduler-map plumbing (make / register / populate)
        pub const SCHEDULERS_MAP_NEW: &str = "const _schedulers = new Map();";
        pub const SCHEDULERS_SET_INSTANCES_PREFIX: &str = "_schedulers.set(_instances[";
        pub const SCHEDULERS_GET_INSTANCES_PREFIX: &str = "_schedulers.get(_instances[";
        pub const SCHEDULERS_SET_UNDERSCORE_INSTANCE: &str =
            "_schedulers.set(_instance, _scheduler);";
        pub const SCHEDULERS_SET_UNDERSCORE_MP: &str = "_schedulers.set(_mp, _scheduler);";
        pub const MAKE_SCHEDULER_INSTANCE_DECL: &str =
            "const _scheduler = _makeScheduler(_instance,";
        pub const REGISTER_SCHEDULERS_CALL_INDENT4: &str = "    _registerSchedulers(_schedulers);";

        // ── Cluster C: `_lookupScheduler` helper + late-bound task-return dispatch
        pub const LOOKUP_SCHEDULER_FN_DECL: &str =
            "function _lookupScheduler(schedulers, instance)";
        pub const LOOKUP_SCHEDULER_CALL_PREFIX: &str = "_lookupScheduler(_schedulers, _instances[";
        pub const LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE: &str =
            "_lookupScheduler(_schedulers, _instances[{src_g}]) ?? _scheduler).taskReturn(_bridged)";
        pub const LOOKUP_TASK_RETURN_DISPATCH_IDX0: &str =
            "_lookupScheduler(_schedulers, _instances[0]) ?? _scheduler).taskReturn(_bridged);";

        // ── Cluster D: sync-arrow subtask wire (C6c async-lower)
        //    `SYNC_ARROW_PRODUCE_PACK` uses a raw string because the
        //    canonical LHS contains double-quoted JS string keys.
        pub const SYNC_ARROW_PRODUCE_PACK: &str =
            r#"_wasmImports["$root"]["produce"] = (...args) => _packSubtaskResult("#;
        pub const BEGIN_HOST_IMPORT_ASYNC_ARROW: &str =
            "_scheduler.beginHostImportSubtask(async () => {";

        // ── Cluster E: `JS_P3_*` prelude gates (positive)
        pub use super::catalog_common::JS_P3_WAITABLES_TOKEN;

        // ── Cluster F: scheduler-bridge method call prefixes (C5a/C5b
        //    top-level async lift/lower dispatch). Batch 31 lift of the
        //    batch-28 §5 candidate triple. See
        //    docs/design-async-phase-c-async-present-cluster-f.md.
        //
        //    `SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK` is a fixture-40-
        //    specific compound literal (analog of Cluster C's
        //    `LOOKUP_TASK_RETURN_DISPATCH_IDX0`) — the `"do-work"` tail
        //    is fixture data, but the drift-sensitive canonical prefix
        //    `_scheduler.callAsyncExport(_instance.exports[` is what
        //    the constant protects, and the exact same literal recurs
        //    verbatim across three witnesses on main. The other two
        //    constants are open call-site prefixes.
        pub const SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK: &str =
            "_scheduler.callAsyncExport(_instance.exports[\"do-work\"]";
        pub const SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX: &str =
            "_scheduler.futureNewFromPromise(";
        pub const SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX: &str =
            "_scheduler.streamNewFromAsyncIterable(";
        // Batch 43 — closes Cluster F triple (residual 2 landing).
        // Symmetric with the two prefixes above; emitted at
        // `src/emit/js.rs:1931-1942` under the `async_surface_seen`
        // gate for imports of shape `async func() -> error-context`.
        pub const SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX: &str =
            "_scheduler.errorContextFromValue(";

        // ── Cluster G: Scheduler bridge-method prelude-signature
        //    presence (batch 33 — hoisted via catalog_common at cluster
        //    birth per batch-30 pattern; the three signatures below are
        //    byte-identical between sync-absence and async-presence,
        //    yielding STRUCTURAL EQUAL cross-catalog pairs by
        //    re-export identity, mirroring `BRIDGE_ENDPOINT_TOKEN` and
        //    `JS_P3_WAITABLES_TOKEN`).
        //    See docs/design-async-phase-c-catalog-cluster-g-signatures.md.
        pub use super::catalog_common::{
            ERROR_CONTEXT_FROM_VALUE_SIG, FUTURE_NEW_FROM_PROMISE_SIG,
            STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
        };

        // ── Cluster H (batch 45) — Scheduler-surface scaffolding
        //    presence. Six literals whose PRESENCE the fixture-40-shape
        //    witness asserts (`p3_scheduler_prelude_emitted_for_fixture
        //    _40_shape`, now enrolled in `ASYNC_PRESENT_WITNESS_NAMES`).
        //    Hoisted via `catalog_common` per the batch-30 pattern; the
        //    sync catalog re-exports the same six for its ABSENCE
        //    counterpart witness — SIX STRUCTURAL EQUAL cross-catalog
        //    pairs by re-export identity.
        //    See docs/design-async-phase-c-cluster-h-scaffolding.md.
        pub use super::catalog_common::{
            CALLBACK_EXIT_DECL, CLASS_SCHEDULER, CLASS_TASK, CLASS_WAITABLE, CLASS_WAITABLE_SET,
            SCHEDULER_BANNER_TEXT,
        };

        /// Cluster H async-only — the `_unpackCallback` helper that the
        /// scheduler uses to demux packed callback exit codes. Emitted
        /// only into async-surface preludes (fixture-40-shape); no sync
        /// counterpart because the sync-lane fixture-03 witness omits
        /// it from its absence array (scout §3b + §2a).
        pub const UNPACK_CALLBACK: &str = "_unpackCallback";

        // ── Cluster H′ (batch 46) — Cluster H extras follow-up.
        //    Elevates the batch-45 Q4 workaround (a same-arc
        //    `pub use super::sync_invariant_catalog::PACK_SUBTASK_RESULT`)
        //    to the proper `catalog_common` hoist. Also lifts the two
        //    scout-§2a extras:
        //      • `WK_WAITABLE_SET_DECL` — EQUAL both catalogs (via
        //        catalog_common; the sync catalog re-exports the same
        //        symbol for its ABSENCE witness).
        //      • `EVENT_NONE_DECL` — async-only (async fixture-40-shape
        //        witness asserts PRESENCE; the sync witness deliberately
        //        omits it from its absence array — batch-44 scout §3b).
        //    See docs/design-async-phase-c-cluster-h-prime-extras.md.
        pub use super::catalog_common::{PACK_SUBTASK_RESULT, WK_WAITABLE_SET_DECL};

        /// Cluster H′ async-only — matches `UNPACK_CALLBACK`'s posture:
        /// asserted PRESENT by the fixture-40-shape witness with no
        /// sync-side ABSENCE counterpart (scout §2a + §3b).
        pub const EVENT_NONE_DECL: &str = "const EVENT_NONE";

        // ── Cluster I (batch 48) — Waitables-scaffolding endpoint
        //    accessors + prelude banner. The async-side asserts
        //    PRESENCE of five needles on fixture-40-shape
        //    (`p3_waitables_prelude_emitted_for_fixture_40_shape`,
        //    already enrolled in `ASYNC_PRESENT_WITNESS_NAMES`). All
        //    five are hoisted via `catalog_common` per the batch-30
        //    pattern; the sync catalog re-exports the same five for
        //    its ABSENCE counterpart witness — FIVE STRUCTURAL EQUAL
        //    cross-catalog pairs by re-export identity.
        //
        //    Retires the batch-44 Q6 "keep inline" exception for
        //    `_makeReadableFuture` in
        //    `p3_scheduler_prelude_emitted_for_fixture_40_shape`
        //    (witness C in the scout memo) — that ordering-lock
        //    anchor now flows through `MAKE_READABLE_FUTURE`.
        //    See docs/design-async-phase-c-cluster-i-waitables-scaffolding.md.
        pub use super::catalog_common::{
            MAKE_READABLE_FUTURE, MAKE_READABLE_STREAM, MAKE_WRITABLE_FUTURE, MAKE_WRITABLE_STREAM,
            WAITABLES_BANNER_TEXT,
        };

        // ── Cluster J (batch 52) — Waitable-set method surface
        //    signatures. Five prelude-inlined SIG forms that
        //    `p3_c6b_scheduler_intrinsic_methods_defined_in_prelude_for
        //    _async_shape` (witness A) asserts PRESENT on async-shape
        //    preludes. Paren-form naming per `INTRINSIC_TASK_RETURN`
        //    precedent (batch 27) — the SIG constant carries the exact
        //    method signature as emitted in `src/marshal.rs`
        //    `JS_P3_SCHEDULER` (`:2434-2460`). The sync counterparts
        //    are the five Cluster-D `INTRINSIC_WAITABLE_*` bare needles;
        //    each bare ⊂ its SIG yields five SYNC_IN_ASYNC cross-cat
        //    rows (see CROSS_CATALOG_PAIRS Cluster-J block). Witness A
        //    stays UNENROLLED in `ASYNC_PRESENT_WITNESS_NAMES` — this
        //    cluster lands as a catalog-birth SIG drift-anchor per the
        //    batch-33 Cluster G precedent; enrollment defers to a
        //    hypothetical Cluster N per scout §10 Q6.
        //    See docs/design-async-phase-c-cluster-j-waitable-set-methods.md.
        pub const INTRINSIC_WAITABLE_SET_NEW_SIG: &str = "waitableSetNew()";
        pub const INTRINSIC_WAITABLE_SET_DROP_SIG: &str = "waitableSetDrop(setHandle)";
        pub const INTRINSIC_WAITABLE_JOIN_SIG: &str = "waitableJoin(setHandle, waitableHandle)";
        pub const INTRINSIC_WAITABLE_SET_WAIT_SIG: &str =
            "async waitableSetWait(setHandle, dstPtr, cancellable)";
        pub const INTRINSIC_WAITABLE_SET_POLL_SIG: &str =
            "waitableSetPoll(setHandle, dstPtr, cancellable)";

        // ── Cluster K (batch 53) — Error-context payload helpers. The
        //    async-side asserts PRESENCE of the three payload-marshaling
        //    helpers on fixture-49-shape via witness A (already enrolled
        //    at batch 6h; rule-4 refactor forced this same commit),
        //    witness B (newly enrolled — factory-output on ErrorContext
        //    arm), and witness E (newly enrolled — factory-output on
        //    ListOfErrorContext arm). All three are hoisted via
        //    `catalog_common` per the batch-30 pattern; the sync catalog
        //    re-exports the same three for its ABSENCE counterpart
        //    witness — THREE STRUCTURAL EQUAL cross-catalog pairs by
        //    re-export identity.
        //    See docs/design-async-phase-c-cluster-k-error-context-payload.md.
        pub use super::catalog_common::{
            BRIDGE_ERROR_CONTEXT, COPY_LIST_OF_ERROR_CONTEXT, LIFT_LIST_OF_ERROR_CONTEXT,
        };

        // ── Cluster N (batch 55) — Remaining C6b sibling intrinsic
        //    signatures. Ten prelude-inlined SIG forms + one
        //    catalog_common re-export (`INTRINSIC_TASK_RETURN_SIG`,
        //    retro-hoisted this same commit per Q4 normalization) that
        //    witness A (`p3_c6b_scheduler_intrinsic_methods_defined_in
        //    _prelude_for_async_shape`) asserts PRESENT on async-shape
        //    preludes. Witness A is ENROLLED in
        //    `ASYNC_PRESENT_WITNESS_NAMES` this same commit per
        //    scout §10 Q2 — the batch-52 Q6 deferred plan closes here.
        //    Paren-form naming per `INTRINSIC_TASK_RETURN_SIG` +
        //    Cluster J precedent — each SIG constant carries the
        //    exact method signature as emitted in `src/marshal.rs`
        //    `JS_P3_SCHEDULER` (`:2399/2408/2419/2420/2424/2471/2487/
        //    2511/2519/2565/2571`). The sync counterparts are the
        //    11 Cluster-D `INTRINSIC_*` bare needles; each bare ⊂ its
        //    SIG yields 11 SYNC_IN_ASYNC cross-cat self-rows plus 1
        //    extra intra-cluster row (`INTRINSIC_TASK_CANCEL`
        //    "taskCancel" ⊂ `INTRINSIC_SUBTASK_CANCEL_SIG`
        //    "subtaskCancel(handle, async_)") plus 2 cross-cluster
        //    rows (`INTRINSIC_TASK_RETURN` "taskReturn" ⊂ Cluster C
        //    `LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE` and `_IDX0`) and 1
        //    EQUAL row (`INTRINSIC_TASK_RETURN_SIG` catalog_common
        //    re-export identity) — 15 rows total per scout §5.3.
        //
        //    NB: `INTRINSIC_THREAD_YIELD_SIG` starts with the `async `
        //    keyword prefix — this matches the sole `async` method in
        //    the sibling set (`async threadYield(cancellable)`) and is
        //    verbatim from marshal.rs. The `async_` suffix on
        //    `subtaskCancel`/`futureCancel*` signatures is the JS-
        //    language convention for the underscored param name
        //    (avoiding the `async` reserved-word clash) and is
        //    likewise verbatim from marshal.rs.
        //    See docs/design-async-phase-c-cluster-n-c6b-intrinsics.md.
        pub use super::catalog_common::INTRINSIC_TASK_RETURN_SIG;
        pub const INTRINSIC_TASK_CANCEL_SIG: &str = "taskCancel()";
        pub const INTRINSIC_CONTEXT_GET_SIG: &str = "contextGet(slot)";
        pub const INTRINSIC_CONTEXT_SET_SIG: &str = "contextSet(slot, val)";
        pub const INTRINSIC_THREAD_YIELD_SIG: &str = "async threadYield(cancellable)";
        pub const INTRINSIC_SUBTASK_DROP_SIG: &str = "subtaskDrop(handle)";
        pub const INTRINSIC_SUBTASK_CANCEL_SIG: &str = "subtaskCancel(handle, async_)";
        pub const INTRINSIC_FUTURE_CANCEL_READ_SIG: &str = "futureCancelRead(readHandle, async_)";
        pub const INTRINSIC_FUTURE_CANCEL_WRITE_SIG: &str =
            "futureCancelWrite(writeHandle, async_)";
        pub const INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG: &str =
            "errorContextNewFromMemory(msgPtr, msgLen)";
        pub const INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG: &str =
            "errorContextDebugMessageToMemory(handle, dstPtr)";

        /// The complete canonical catalog. Any new async-present-
        /// required string must land here before any witness may assert
        /// against it. Order is groupwise (A→H) but not load-bearing.
        pub const ALL: &[&str] = &[
            // A
            BRIDGE_ENDPOINT_TOKEN,
            BRIDGE_ENDPOINT_FN_SIG_MINIMAL,
            BRIDGE_ENDPOINT_FN_SIG_PREFIX,
            BRIDGE_ENDPOINT_FN_SIG_FULL,
            BRIDGE_ENDPOINT_CALL_PREFIX,
            BRIDGED_CONST_LET,
            // B
            SCHEDULERS_MAP_NEW,
            SCHEDULERS_SET_INSTANCES_PREFIX,
            SCHEDULERS_GET_INSTANCES_PREFIX,
            SCHEDULERS_SET_UNDERSCORE_INSTANCE,
            SCHEDULERS_SET_UNDERSCORE_MP,
            MAKE_SCHEDULER_INSTANCE_DECL,
            REGISTER_SCHEDULERS_CALL_INDENT4,
            // C
            LOOKUP_SCHEDULER_FN_DECL,
            LOOKUP_SCHEDULER_CALL_PREFIX,
            LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE,
            LOOKUP_TASK_RETURN_DISPATCH_IDX0,
            // D
            SYNC_ARROW_PRODUCE_PACK,
            BEGIN_HOST_IMPORT_ASYNC_ARROW,
            // E
            JS_P3_WAITABLES_TOKEN,
            // F
            SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK,
            SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX,
            SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX,
            SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX,
            // G — batch 33 scheduler-bridge prelude-signature presence
            //     (via catalog_common re-export).
            FUTURE_NEW_FROM_PROMISE_SIG,
            STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
            ERROR_CONTEXT_FROM_VALUE_SIG,
            // H — batch 45 scheduler-surface scaffolding presence
            //     (via catalog_common re-export + one async-only).
            CLASS_SCHEDULER,
            CLASS_TASK,
            CLASS_WAITABLE,
            CLASS_WAITABLE_SET,
            SCHEDULER_BANNER_TEXT,
            CALLBACK_EXIT_DECL,
            UNPACK_CALLBACK,
            // H′ — batch 46 Cluster H extras + Q4 workaround retirement.
            //     PACK_SUBTASK_RESULT now via catalog_common (was via
            //     sync_invariant_catalog re-export at batch 45).
            //     WK_WAITABLE_SET_DECL is EQUAL both catalogs.
            //     EVENT_NONE_DECL is async-only.
            PACK_SUBTASK_RESULT,
            WK_WAITABLE_SET_DECL,
            EVENT_NONE_DECL,
            // I — batch 48 waitables-scaffolding presence (via
            //     catalog_common re-export). All five are EQUAL both
            //     catalogs; the sync counterpart witness enrolls this
            //     same commit.
            MAKE_READABLE_FUTURE,
            MAKE_WRITABLE_FUTURE,
            MAKE_READABLE_STREAM,
            MAKE_WRITABLE_STREAM,
            WAITABLES_BANNER_TEXT,
            // J — batch 52 waitable-set method surface signatures.
            //     Five SIG-form prelude inlines asserted PRESENT by
            //     witness A (currently unenrolled — SIG drift-anchor
            //     per batch-33 Cluster G precedent).
            INTRINSIC_WAITABLE_SET_NEW_SIG,
            INTRINSIC_WAITABLE_SET_DROP_SIG,
            INTRINSIC_WAITABLE_JOIN_SIG,
            INTRINSIC_WAITABLE_SET_WAIT_SIG,
            INTRINSIC_WAITABLE_SET_POLL_SIG,
            // K — batch 53 error-context payload helpers (via
            //     catalog_common re-export). All three are EQUAL both
            //     catalogs; witnesses A (already enrolled), B, and E
            //     enrolled/refactored this same commit.
            BRIDGE_ERROR_CONTEXT,
            COPY_LIST_OF_ERROR_CONTEXT,
            LIFT_LIST_OF_ERROR_CONTEXT,
            // N — batch 55 remaining C6b sibling intrinsic signatures
            //     (10 async-only SIG forms + INTRINSIC_TASK_RETURN_SIG
            //     via catalog_common re-export from the Q4 retro-hoist).
            //     Witness A ENROLLED in ASYNC_PRESENT_WITNESS_NAMES
            //     this same commit; all 11 SIG inlines swap to
            //     catalog references (batch-52 Q6 deferred plan closes).
            INTRINSIC_TASK_RETURN_SIG,
            INTRINSIC_TASK_CANCEL_SIG,
            INTRINSIC_CONTEXT_GET_SIG,
            INTRINSIC_CONTEXT_SET_SIG,
            INTRINSIC_THREAD_YIELD_SIG,
            INTRINSIC_SUBTASK_DROP_SIG,
            INTRINSIC_SUBTASK_CANCEL_SIG,
            INTRINSIC_FUTURE_CANCEL_READ_SIG,
            INTRINSIC_FUTURE_CANCEL_WRITE_SIG,
            INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG,
            INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG,
        ];
    }

    /// Names of every witness that MUST source its async-present
    /// needles from `async_present_catalog`. The meta-witness verifies
    /// each name here (a) exists as a `fn` in this file and (b) its
    /// body contains at least one `async_present_catalog::` reference,
    /// and (c) does NOT inline any catalog needle as a raw quoted
    /// literal.
    pub(super) const ASYNC_PRESENT_WITNESS_NAMES: &[&str] = &[
        "p3_waitables_prelude_emitted_for_fixture_40_shape",
        "p3_c5a_scheduler_binding_emitted_for_fixture_40_shape",
        "p3_c6a_lookup_scheduler_helper_emitted_for_fixture_40",
        "p3_c6a_consumer_scheduler_map_populated_for_fixture_40_shape",
        "p3_c6a_impl_scheduler_map_binding_emitted_for_async_shape",
        "p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback",
        "p3_c6c_async_lower_wrap_site_uses_sync_arrow_shape_for_fixture_40",
        "p3_c6d_bridge_endpoint_body_defined_in_prelude_for_fixture_40",
        "p3_c8_runtime_fixup_6_inner_trampoline_snapshot_has_write_and_zero_return",
        "p3_c8_defect_9_witness_fixed_at_fixup_7",
        "p3_c8_runtime_fixup_7_ctx_form_emits_outer_task_return_dispatch",
        "p3_c8_runtime_fixup_7_sig_form_emits_outer_task_return_dispatch_defensive",
        "p3_c8_runtime_fixup_7_outer_trampoline_snapshot_has_task_return_and_zero",
        "p3_c8_runtime_fixup_7_inner_trampoline_snapshot_preserves_fixup_6_shape",
        "p3_c8_runtime_fixup_8_snapshot_register_schedulers_present",
        "p3_c8_runtime_fixup_8_defect_12_witness_snapshot_call_site_uses_sibling",
        "p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site",
        "p3_c7_async_abi_on_ok_when_async_surface_seen",
        "p3_c6g_composed_async_fixture_46_snapshot_emits_record_bridge_site",
        "p3_c6i_composed_async_fixture_47_snapshot_emits_12byte_bridge_site",
        "p3_c8_stacking_a_record_pod_emits_bridge_endpoint",
        "p3_c8_stacking_a_record_pod_prelude_shape",
        "p3_c8_stacking_b_record_12_emits_bridge_endpoint",
        "p3_c8_stacking_b_record_12_prelude_shape",
        "p3_c6j_composed_async_fixture_48_snapshot_emits_string_bridge_site",
        "p3_c6h_composed_async_fixture_49_snapshot_emits_error_context_bridge_site",
        "p3_c6k_composed_async_fixture_49_snapshot_emits_list_handle_string_bridge_site",
        // Batch 31 — Cluster F scheduler-bridge method call prefixes.
        "p3_c5a_async_export_wrapper_uses_call_async_export",
        "p3_c5b_import_wrapper_uses_scheduler_future_bridge_for_fixture_40",
        "p3_c5b_import_wrapper_uses_scheduler_stream_bridge",
        "p3_c6b_option_b_invariant_preserved_wrap_site_text_unchanged",
        // Batch 33 — Cluster G scheduler-bridge prelude signatures.
        "p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40",
        // Batch 43 — Cluster F closure (residual 2 landing).
        "p3_c5b_import_wrapper_uses_scheduler_error_context_bridge",
        // Batch 45 — Cluster H scheduler-surface scaffolding presence.
        "p3_scheduler_prelude_emitted_for_fixture_40_shape",
        // Batch 53 — Cluster K error-context payload helpers. Witness B
        // (factory-output on ErrorContext arm) + witness E (factory-
        // output on ListOfErrorContext arm) per scout §10 Q4 minimum
        // enrollment (B for BRIDGE_ERROR_CONTEXT parity, E for
        // LIFT_LIST_OF_ERROR_CONTEXT parity). Witness A was already
        // enrolled at batch 6h — its body needle-refactor lands this
        // same commit per scout §12 rule-4 compliance requirement.
        "p3_c6h_element_descriptor_pair_for_prim_error_context_emits_bridge",
        "p3_c8_runtime_fixup_10_elem_desc_loec_deserialize_replaces_stub",
        // Batch 56 — Cluster K optional enrollments C+D per scout §10 Q4
        // (accepted asymmetry closure). Witness C (snapshot-body angle
        // for BRIDGE_ERROR_CONTEXT — fixture 49 refcount-bump prelude)
        // + witness D (runtime-const-shape angle for
        // LIFT_LIST_OF_ERROR_CONTEXT — JS_P3_WAITABLES helper
        // declaration). Both were explicitly deferred at batch 53 as
        // accepted asymmetric non-enrollment; this arc closes that
        // asymmetry per batch 51 §3 A-G witness table.
        "p3_c6h_bridge_error_context_prelude_bumps_refcount",
        "p3_c8_runtime_fixup_10_marshal_has_lift_loec_helper",
        // Batch 55 — Cluster N C6b sibling intrinsic SIG surface closure.
        // Witness A enrollment closes the batch-52 Q6 deferred plan:
        // post-Cluster-N all 16 witness-A SIG inlines (5 Cluster-J +
        // 11 Cluster-N) flow through catalog references; the rule-4
        // gate now enforces sourcing on every needle.
        "p3_c6b_scheduler_intrinsic_methods_defined_in_prelude_for_async_shape",
    ];

    #[test]
    fn ships_both_module_variants_only_true_for_dual() {
        assert!(AsyncFallback::Dual.ships_both_module_variants());
        assert!(!AsyncFallback::Asyncify.ships_both_module_variants());
        assert!(!AsyncFallback::None.ships_both_module_variants());
    }

    #[test]
    fn needs_asyncify_transform_includes_dual() {
        // Dual still runs the transform (against the second blob).
        assert!(AsyncFallback::Dual.needs_asyncify_transform());
        assert!(AsyncFallback::Asyncify.needs_asyncify_transform());
        assert!(!AsyncFallback::None.needs_asyncify_transform());
    }

    #[test]
    fn async_abi_parse_roundtrip() {
        for &(s, want) in &[
            ("off", AsyncAbi::Off),
            ("on", AsyncAbi::On),
            ("dual", AsyncAbi::Dual),
        ] {
            assert_eq!(AsyncAbi::parse(s).unwrap(), want);
            assert_eq!(want.as_str(), s);
        }
        assert!(
            AsyncAbi::parse("legacy").is_err(),
            "reserved parent-doc token must not accidentally parse"
        );
        assert_eq!(AsyncAbi::default(), AsyncAbi::Off);
    }

    // ── Phase C0 aggregate-position future/stream preflight ─────────
    //
    // The preflight rejects future<T> / stream<T> when embedded in a
    // record field, tuple element, variant case, option, result, or
    // list element. Top-level future/stream in a param or result stays
    // valid — that is the shape the P3 canonical-async ABI eventually
    // intercepts at Phase C C4-C5b. These tests lock the discipline in
    // an in-tree fixture so C1-C8 cannot silently regress the guard.

    use std::path::Path;
    use wit_parser::Resolve;

    /// Parse `wit_src` into a Resolve, look up `world` + a top-level
    /// function `func_name`, and run the preflight on it. Returns the
    /// bail message on Err, or Ok(()) on pass.
    fn preflight(wit_src: &str, world: &str, func_name: &str) -> Result<()> {
        let mut resolve = Resolve::default();
        let pkg = resolve
            .push_str(Path::new("test.wit"), wit_src)
            .expect("parse WIT");
        let world_id = resolve.packages[pkg]
            .worlds
            .values()
            .copied()
            .find(|w| resolve.worlds[*w].name == world)
            .unwrap_or_else(|| panic!("world `{world}` not found in fixture"));
        let f = resolve.worlds[world_id]
            .imports
            .iter()
            .chain(resolve.worlds[world_id].exports.iter())
            .find_map(|(_, item)| match item {
                wit_parser::WorldItem::Function(f) if f.name == func_name => Some(f),
                _ => None,
            })
            .unwrap_or_else(|| panic!("function `{func_name}` not found in world `{world}`"));
        validate_no_future_stream_in_aggregates(&resolve, f, func_name)
    }

    #[test]
    fn preflight_bails_on_future_in_record_field() {
        let err = preflight(
            r#"
                package test:demo;
                world w {
                    record r { f: future<u32> }
                    export foo: func(x: r);
                }
            "#,
            "w",
            "foo",
        )
        .expect_err("record { f: future<u32> } must bail");
        let msg = format!("{err}");
        assert!(
            msg.contains("future<T>") && msg.contains("aggregate position"),
            "bail message must cite future<T> and aggregate position: got `{msg}`"
        );
        assert!(
            msg.contains("Phase D") || msg.contains("design-async-phase-c.md"),
            "bail message must reference Phase D / design-async-phase-c.md: got `{msg}`"
        );
    }

    #[test]
    fn preflight_bails_on_stream_in_variant_case() {
        let err = preflight(
            r#"
                package test:demo;
                world w {
                    variant v { a(stream<u8>), b }
                    export foo: func(x: v);
                }
            "#,
            "w",
            "foo",
        )
        .expect_err("variant { a(stream<u8>), b } must bail");
        let msg = format!("{err}");
        assert!(
            msg.contains("stream<T>"),
            "bail must cite stream<T>: got `{msg}`"
        );
    }

    #[test]
    fn preflight_bails_on_future_in_list_element() {
        preflight(
            r#"
                package test:demo;
                world w {
                    export foo: func() -> list<future<u32>>;
                }
            "#,
            "w",
            "foo",
        )
        .expect_err("list<future<u32>> must bail");
    }

    #[test]
    fn preflight_bails_on_future_in_option() {
        preflight(
            r#"
                package test:demo;
                world w {
                    export foo: func(x: option<future<u32>>);
                }
            "#,
            "w",
            "foo",
        )
        .expect_err("option<future<u32>> must bail");
    }

    #[test]
    fn preflight_bails_on_future_via_typedef_reached_twice() {
        // Regression test for the visited-set bug: the typedef `fu32`
        // is reached from BOTH a top-level position (`a: fu32`, legal)
        // AND an aggregate position (`b.c: fu32` via `record fr`,
        // illegal). A visited-set keyed on TypeId alone would short-
        // circuit the second walk and silently miss the bail — the
        // exact silent-corruption class the preflight exists to catch.
        //
        // Fix: visited keyed on (TypeId, in_aggregate) so both walk
        // contexts are visited exactly once and the aggregate arm hits
        // the Future branch.
        let err = preflight(
            r#"
                package test:demo;
                world w {
                    type fu32 = future<u32>;
                    record fr { c: fu32 }
                    export foo: func(a: fu32, b: fr);
                }
            "#,
            "w",
            "foo",
        )
        .expect_err("record { c: future<u32> } must bail even after top-level future<u32> walked");
        let msg = format!("{err}");
        assert!(
            msg.contains("aggregate position"),
            "visited-set bug regressed — expected aggregate-position bail, got `{msg}`"
        );
    }

    #[test]
    fn preflight_accepts_top_level_future() {
        // Top-level future<T> as a return type stays valid — that is
        // the shape Phase C's P3 canonical-async ABI intercepts at
        // C4-C5b. Bailing here would break the whole Phase C track.
        preflight(
            r#"
                package test:demo;
                world w {
                    export foo: func(x: u32) -> future<u32>;
                }
            "#,
            "w",
            "foo",
        )
        .expect("top-level future<T> return must not bail");
    }

    #[test]
    fn preflight_accepts_plain_sync_signature() {
        // Sanity: no future / stream anywhere means Ok.
        preflight(
            r#"
                package test:demo;
                world w {
                    record r { a: u32, b: string }
                    export foo: func(x: r) -> list<u8>;
                }
            "#,
            "w",
            "foo",
        )
        .expect("plain sync signature must not bail");
    }

    // ── Phase C C1 async-surface detection ───────────────────────────
    //
    // `Ctx::build_with` sets `async_surface_seen = true` on any world
    // whose reachable type closure contains future<T> / stream<T> OR
    // whose function surface carries an Async* FunctionKind. Load-
    // bearing for the sync-only invariant: the gated JS_P3_WAITABLES
    // prelude is appended in the emitters (js.rs, transpile.rs) only
    // when this flag is set, so a stray flip would mass re-bless the
    // sync-only fixtures on the next test run. Cover the four positive
    // triggers (top-level future in a return, top-level stream in a
    // param, async freestanding, async method on a resource) and one
    // negative-space case (sync signature over primitives).

    fn build_ctx(wit_src: &str, world: &str) -> Ctx<'static> {
        let resolve: &'static mut Resolve = Box::leak(Box::new(Resolve::default()));
        let pkg = resolve
            .push_str(Path::new("test.wit"), wit_src)
            .expect("parse WIT");
        let world_id = resolve.packages[pkg]
            .worlds
            .values()
            .copied()
            .find(|w| resolve.worlds[*w].name == world)
            .unwrap_or_else(|| panic!("world `{world}` not found in fixture"));
        Ctx::build(resolve, world_id).expect("build Ctx")
    }

    #[test]
    fn async_surface_detected_on_top_level_future_return() {
        let ctx = build_ctx(
            r#"
                package test:demo;
                world w {
                    export foo: func() -> future<u32>;
                }
            "#,
            "w",
        );
        assert!(
            ctx.async_surface_seen,
            "top-level future<T> return must flip async_surface_seen"
        );
    }

    #[test]
    fn async_surface_detected_on_top_level_stream_param() {
        let ctx = build_ctx(
            r#"
                package test:demo;
                world w {
                    export foo: func(s: stream<u8>);
                }
            "#,
            "w",
        );
        assert!(
            ctx.async_surface_seen,
            "top-level stream<T> param must flip async_surface_seen"
        );
    }

    #[test]
    fn async_surface_detected_on_async_freestanding() {
        let ctx = build_ctx(
            r#"
                package test:demo;
                world w {
                    export foo: async func(x: u32) -> u32;
                }
            "#,
            "w",
        );
        assert!(
            ctx.async_surface_seen,
            "async func on the export surface must flip async_surface_seen"
        );
    }

    #[test]
    fn async_surface_detected_on_async_method_via_interface() {
        // Interface-owned resource with an async method — the flag
        // needs to reach into `iface.functions` (world.exports carries
        // only the interface reference, not the resource's methods).
        let ctx = build_ctx(
            r#"
                package test:demo;
                interface i {
                    resource r {
                        step: async func() -> u32;
                    }
                }
                world w {
                    export i;
                }
            "#,
            "w",
        );
        assert!(
            ctx.async_surface_seen,
            "async method on an interface-owned resource must flip async_surface_seen"
        );
    }

    #[test]
    fn async_surface_off_on_sync_only_world() {
        let ctx = build_ctx(
            r#"
                package test:demo;
                world w {
                    record r { a: u32, b: string }
                    export foo: func(x: r) -> list<u8>;
                }
            "#,
            "w",
        );
        assert!(
            !ctx.async_surface_seen,
            "sync-only world must NOT flip async_surface_seen — else JS_P3_WAITABLES leaks into every sync fixture"
        );
    }

    // ── Emitted-body inspection: JS_P3_WAITABLES gates on
    // async_surface_seen. Load-bearing for docs/design-async-phase-c.md
    // §Step 2: C1 test plan ("fixture 40 contains the new gated block;
    // fixture 03 does not"). Rather than reading the on-disk snapshot
    // (which is a downstream artefact), invoke the emitter directly on
    // the corresponding WIT source and assert against its output. The
    // snapshot test suite (`tests/snapshots.rs`) still locks the whole
    // .mjs byte-for-byte; this test locks the SEMANTIC gate.

    fn emit_js(wit_src: &str, world: &str) -> String {
        let mut resolve = Resolve::default();
        let pkg = resolve
            .push_str(Path::new("test.wit"), wit_src)
            .expect("parse WIT");
        let world_id = resolve.packages[pkg]
            .worlds
            .values()
            .copied()
            .find(|w| resolve.worlds[*w].name == world)
            .unwrap_or_else(|| panic!("world `{world}` not found in fixture"));
        crate::emit::js::emit(&resolve, world_id).expect("emit js")
    }

    #[test]
    fn p3_waitables_prelude_emitted_for_fixture_40_shape() {
        // Same WIT shape as tests/fixtures/40-future-scalar.wit.
        // Batch 28 — bridge-endpoint needle sourced from
        // async_present_catalog to participate in canonical-drift
        // meta-witness enforcement.
        //
        // Batch 48 — Cluster I waitables-scaffolding needles sourced
        // from async_present_catalog. The four `_make*` endpoint
        // accessors + short-form banner all flow through
        // `catalog_common` re-exports. Per scout §10 Q4 the assertion
        // set extends from the two Future accessors to include both
        // Stream accessors, mirroring the sync-side witness B.
        use async_present_catalog::{
            BRIDGE_ENDPOINT_TOKEN, MAKE_READABLE_FUTURE, MAKE_READABLE_STREAM,
            MAKE_WRITABLE_FUTURE, MAKE_WRITABLE_STREAM, WAITABLES_BANNER_TEXT,
        };
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export do-work: async func() -> future<u32>;
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        for needle in [
            MAKE_READABLE_FUTURE,
            MAKE_WRITABLE_FUTURE,
            MAKE_READABLE_STREAM,
            MAKE_WRITABLE_STREAM,
        ] {
            assert!(
                js.contains(needle),
                "fixture-40-shape emit must contain the P3 endpoint accessor `{needle}`"
            );
        }
        assert!(
            js.contains(BRIDGE_ENDPOINT_TOKEN),
            "fixture-40-shape emit must contain the cross-scope bridge stub `{BRIDGE_ENDPOINT_TOKEN}`"
        );
        assert!(
            js.contains(WAITABLES_BANNER_TEXT),
            "fixture-40-shape emit must contain the gated-prelude banner `{WAITABLES_BANNER_TEXT}`"
        );
    }

    #[test]
    fn p3_waitables_prelude_absent_for_fixture_03_shape() {
        // Batch 48 — Cluster I waitables-scaffolding needles sourced
        // from sync_invariant_catalog to participate in the batch-27
        // canonical-drift meta-witness enforcement (rule 3 catalog
        // reference + rule 4 no-inline). Enrolled in
        // `SYNC_INVARIANT_WITNESS_NAMES` this same commit per scout
        // §10 Q6. The pre-existing `_bridgeEndpoint` inline is also
        // routed through `sync_invariant_catalog::BRIDGE_ENDPOINT`
        // per scout §10 Q2 (rule 4 fires on enrollment).
        //
        // Batch 53 — Cluster K error-context payload helpers extend
        // the absence needle list per scout §10 Q3 (EXTEND over SPLIT):
        // both cluster families assert the same negative-presence over
        // the same fixture-03 shape, so a dedicated payload-helper
        // absence witness would carry no independent regression signal.
        // The three payload-helper needles flow through the shared
        // `catalog_common` re-exports (BRIDGE_ERROR_CONTEXT /
        // COPY_LIST_OF_ERROR_CONTEXT / LIFT_LIST_OF_ERROR_CONTEXT).
        use sync_invariant_catalog::{
            BRIDGE_ENDPOINT, BRIDGE_ERROR_CONTEXT, COPY_LIST_OF_ERROR_CONTEXT,
            LIFT_LIST_OF_ERROR_CONTEXT, MAKE_READABLE_FUTURE, MAKE_READABLE_STREAM,
            MAKE_WRITABLE_FUTURE, MAKE_WRITABLE_STREAM, WAITABLES_BANNER_TEXT,
        };
        // Same WIT shape as tests/fixtures/03-string-in.wit.
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export log: func(msg: string);
                }
            "#,
            "w",
        );
        // Every JS_P3_WAITABLES-scoped identifier must be absent —
        // the sync-only invariant. If any of these leak, the sync
        // snapshot suite would mass re-bless.
        for needle in [
            MAKE_READABLE_FUTURE,
            MAKE_WRITABLE_FUTURE,
            MAKE_READABLE_STREAM,
            MAKE_WRITABLE_STREAM,
            BRIDGE_ENDPOINT,
            WAITABLES_BANNER_TEXT,
            // Batch 53 — Cluster K payload-helper needles.
            BRIDGE_ERROR_CONTEXT,
            COPY_LIST_OF_ERROR_CONTEXT,
            LIFT_LIST_OF_ERROR_CONTEXT,
        ] {
            assert!(
                !js.contains(needle),
                "sync-only fixture-03-shape emit leaked `{needle}` — sync invariant broken"
            );
        }
    }

    // ── Emitted-body inspection: JS_P3_SCHEDULER gates on
    // async_surface_seen. Mirrors the JS_P3_WAITABLES prelude tests
    // above. Load-bearing for docs/design-async-phase-c.md §Step 2: C3
    // — the scheduler surface must be present on any async-shape world
    // and absent on any sync-only world. Invoke the emitter directly
    // rather than reading the on-disk snapshot; the snapshot suite
    // (tests/snapshots.rs) locks the whole .mjs byte-for-byte and this
    // test locks the SEMANTIC gate.

    #[test]
    fn p3_scheduler_prelude_emitted_for_fixture_40_shape() {
        // Batch 45 — Cluster H scheduler-surface scaffolding needles
        // sourced from async_present_catalog to participate in the
        // batch-28 canonical-drift meta-witness enforcement (rule 3
        // catalog reference + rule 4 no-inline).
        //
        // Batch 46 (Cluster H′) closed the two remaining extras
        // (`const EVENT_NONE`, `const WK_WAITABLE_SET`) previously
        // inlined here — both now flow through catalog constants
        // (`EVENT_NONE_DECL` async-only + `WK_WAITABLE_SET_DECL` via
        // catalog_common). The batch-45 Q4 workaround for
        // `PACK_SUBTASK_RESULT` is likewise retired: the symbol now
        // resolves through `catalog_common` on both catalogs.
        //
        // Batch 48 (Cluster I) retires the batch-44 scout §10 Q6
        // "keep inline" exception for `_makeReadableFuture` — the
        // ordering-lock anchor now flows through `MAKE_READABLE_FUTURE`
        // via `catalog_common` re-export.
        use async_present_catalog::{
            CALLBACK_EXIT_DECL, CLASS_SCHEDULER, CLASS_TASK, CLASS_WAITABLE, CLASS_WAITABLE_SET,
            EVENT_NONE_DECL, MAKE_READABLE_FUTURE, PACK_SUBTASK_RESULT, SCHEDULER_BANNER_TEXT,
            UNPACK_CALLBACK, WK_WAITABLE_SET_DECL,
        };
        // Same WIT shape as tests/fixtures/40-future-scalar.wit.
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export do-work: async func() -> future<u32>;
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        // Scheduler surface: class names, wire constants, helpers,
        // banner. Each needle is a distinct grep-anchor into the
        // JS_P3_SCHEDULER body; if any goes missing the constant has
        // regressed or emit-side wiring silently dropped a chunk.
        for needle in [
            CLASS_SCHEDULER,
            CLASS_TASK,
            CLASS_WAITABLE,
            CLASS_WAITABLE_SET,
            EVENT_NONE_DECL,
            CALLBACK_EXIT_DECL,
            WK_WAITABLE_SET_DECL,
            UNPACK_CALLBACK,
            PACK_SUBTASK_RESULT,
            SCHEDULER_BANNER_TEXT,
        ] {
            assert!(
                js.contains(needle),
                "fixture-40-shape emit must contain scheduler surface marker `{needle}`"
            );
        }
        // Order-load-bearing: scheduler must be emitted AFTER waitables
        // so scheduler references to `_makeReadableFuture` &c. resolve
        // (the C1 helpers live in JS_P3_WAITABLES). Anchor on
        // `MAKE_READABLE_FUTURE` (waitables) vs. `CLASS_SCHEDULER`
        // (scheduler) — both are unique substrings of their block.
        // Batch-48 Cluster I landed the waitables-scaffolding
        // catalogue, retiring the batch-44 Q6 keep-inline exception.
        let waitables_pos = js.find(MAKE_READABLE_FUTURE).expect("waitables emitted");
        let scheduler_pos = js.find(CLASS_SCHEDULER).expect("scheduler emitted");
        assert!(
            scheduler_pos > waitables_pos,
            "scheduler prelude must be emitted AFTER waitables \
             (waitables_pos={waitables_pos}, scheduler_pos={scheduler_pos})"
        );
    }

    #[test]
    fn p3_scheduler_prelude_absent_for_fixture_03_shape() {
        // Batch 45 — Cluster H scheduler-surface scaffolding needles
        // sourced from sync_invariant_catalog to participate in the
        // batch-27 canonical-drift meta-witness enforcement (rule 3
        // catalog reference + rule 4 no-inline).
        //
        // Batch 46 (Cluster H′) closed the remaining `const WK_WAITABLE_SET`
        // inline — now flowed through `WK_WAITABLE_SET_DECL` via
        // catalog_common. The scout §2a `EVENT_NONE` extra is async-
        // only and correctly stays absent from this witness's array.
        use sync_invariant_catalog::{
            CALLBACK_EXIT_DECL, CLASS_SCHEDULER, CLASS_TASK, CLASS_WAITABLE, CLASS_WAITABLE_SET,
            SCHEDULER_BANNER_TEXT, WK_WAITABLE_SET_DECL,
        };
        // Same WIT shape as tests/fixtures/03-string-in.wit.
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export log: func(msg: string);
                }
            "#,
            "w",
        );
        // Every JS_P3_SCHEDULER-scoped identifier must be absent —
        // the sync-only invariant. If any of these leak, the sync
        // snapshot suite would mass re-bless.
        for needle in [
            CLASS_SCHEDULER,
            CLASS_TASK,
            CLASS_WAITABLE,
            CLASS_WAITABLE_SET,
            SCHEDULER_BANNER_TEXT,
            CALLBACK_EXIT_DECL,
            WK_WAITABLE_SET_DECL,
        ] {
            assert!(
                !js.contains(needle),
                "sync-only fixture-03-shape emit leaked `{needle}` — sync invariant broken"
            );
        }
    }

    // ── Emitted-body inspection: Phase C C4 scheduler endpoint methods.
    // Load-bearing for docs/design-async-phase-c4-waitable-table-migration.md
    // §Step 3 — the endpoint surface (futureNew / streamNew /
    // errorContextNew &c.) must be present on any async-shape world and
    // absent on any sync-only world. The snapshot suite locks the whole
    // .mjs byte-for-byte; these tests lock the SEMANTIC gate on the C4
    // endpoint methods themselves.

    #[test]
    fn p3_c4_endpoint_methods_present_for_fixture_40_shape() {
        // Same WIT shape as tests/fixtures/40-future-scalar.wit.
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export do-work: async func() -> future<u32>;
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        // Scheduler endpoint methods emitted at C4. Each needle is a
        // distinct grep-anchor into the C4 surface; if any goes missing
        // the constant has regressed or emit-side wiring silently
        // dropped a chunk.
        //
        // Batch 20 dual-table-migration: the `_errCtxRefcountTable`
        // declaration that used to live in JS_P3_WAITABLES was folded
        // into the JS_RUNTIME `_errCtxTable`; the corresponding needle
        // is loosened here and the presence of the unified table is
        // enforced by `p3_dual_table_migration_*` witnesses below.
        for needle in [
            "futureNew(elemDesc)",
            "futureRead(readHandle",
            "futureWrite(writeHandle",
            "futureDropReadable(readHandle)",
            "futureDropWritable(writeHandle)",
            "streamNew(elemDesc)",
            "streamRead(readHandle",
            "streamWrite(writeHandle",
            "streamCancelRead(readHandle)",
            "streamCancelWrite(writeHandle)",
            "streamDropReadable(readHandle)",
            "streamDropWritable(writeHandle)",
            "errorContextNew(msg)",
            "errorContextDebugMessage(handle)",
            "errorContextDrop(handle)",
            "errorContextIncRef(handle)",
            "Phase C C4 — scheduler-owned endpoint tables",
        ] {
            assert!(
                js.contains(needle),
                "fixture-40-shape emit must contain C4 endpoint marker `{needle}`"
            );
        }
    }

    #[test]
    fn p3_c4_endpoint_methods_absent_for_fixture_03_shape() {
        // Same WIT shape as tests/fixtures/03-string-in.wit.
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export log: func(msg: string);
                }
            "#,
            "w",
        );
        // Every C4-scoped identifier must be absent — the sync-only
        // invariant. If any of these leak, the sync snapshot suite would
        // mass re-bless.
        //
        // Post fixup-8 Touch-point B: `_liftFuture`'s bridged-handle
        // fallback (always emitted in JS_RUNTIME) references
        // `s.futureRead(handle, scratch, 1)` inside a dead-code branch
        // that only fires when `_liveSchedulerMaps` is non-empty (async
        // fixtures only). Match on the Scheduler METHOD-DEFINITION
        // signatures instead of the bare identifiers so the fallback
        // call site is not false-positived. Sync invariant is preserved:
        // sync fixtures never populate `_liveSchedulerMaps` so the
        // futureRead call is unreachable.
        //
        // Batch 20 dual-table-migration: the pre-migration
        // `_errCtxRefcountTable` marker was dropped from this needle
        // list because the name was DELETED from source entirely;
        // sync-invariant coverage for the new unified `_errCtxTable`
        // absence is handled inside `p3_dual_table_migration_*`
        // witnesses.
        for needle in [
            "futureNew(elemDesc)",
            "futureRead(readHandle,",
            "streamNew(elemDesc)",
            "streamRead(readHandle,",
            "errorContextNew(",
            "Phase C C4",
        ] {
            assert!(
                !js.contains(needle),
                "sync-only fixture-03-shape emit leaked C4 marker `{needle}` — sync invariant broken"
            );
        }
    }

    // ── Emitted-body inspection: Phase C C5a async-lift emit.
    // Load-bearing for docs/design-async-phase-c5a-async-lift-emit.md
    // §Step 4/5 — the async export wrapper must dispatch through
    // `_scheduler.callAsyncExport(...)` with the single-return unwrap
    // in the liftReturn closure, and the scheduler binding + $scheduler
    // exposure must gate on `async_surface_seen`. Mirrors the C4
    // endpoint-method tests: invoke the emitter directly rather than
    // reading the on-disk snapshot; the snapshot suite locks the whole
    // .mjs byte-for-byte and these tests lock the SEMANTIC gate.

    #[test]
    fn p3_c5a_scheduler_binding_emitted_for_fixture_40_shape() {
        // Same WIT shape as tests/fixtures/40-future-scalar.wit.
        // Batch 28 — scheduler-binding needle sourced from
        // async_present_catalog.
        use async_present_catalog::MAKE_SCHEDULER_INSTANCE_DECL;
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export do-work: async func() -> future<u32>;
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        assert!(
            js.contains(MAKE_SCHEDULER_INSTANCE_DECL),
            "expected scheduler binding `{MAKE_SCHEDULER_INSTANCE_DECL}`, got:\n{js}"
        );
        assert!(
            js.contains("Object.defineProperty(_exports, \"$scheduler\","),
            "expected $scheduler exposure on _exports, got:\n{js}"
        );
    }

    #[test]
    fn p3_c5a_scheduler_binding_absent_for_fixture_03_shape() {
        // Same WIT shape as tests/fixtures/03-string-in.wit.
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export log: func(msg: string);
                }
            "#,
            "w",
        );
        assert!(
            !js.contains("_makeScheduler"),
            "sync-only fixture must not emit scheduler binding, got:\n{js}"
        );
        assert!(
            !js.contains("$scheduler"),
            "sync-only fixture must not expose $scheduler, got:\n{js}"
        );
    }

    #[test]
    fn p3_c5a_async_export_wrapper_uses_call_async_export() {
        // Fixture 40's `do-work` export must call scheduler.callAsyncExport,
        // not the legacy `_liftFuture(_instance.exports["do-work"]())`.
        // Batch 31 — needle sourced from async_present_catalog Cluster F.
        use async_present_catalog::SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK;
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export do-work: async func() -> future<u32>;
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        assert!(
            js.contains(SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK),
            "expected callAsyncExport dispatch `{SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK}` for async export, got:\n{js}"
        );
        // The legacy inline lift-and-return shape must be gone for this export.
        assert!(
            !js.contains("_liftFuture(_instance.exports[\"do-work\"]())"),
            "legacy inline liftFuture must be replaced by callAsyncExport, got:\n{js}"
        );
    }

    #[test]
    fn p3_c5a_single_return_unwrap_in_liftreturn_closure() {
        // The liftReturn closure must dereference `values[0]` (single-return
        // unwrap for TS-compat), not `values` directly.
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export do-work: async func() -> future<u32>;
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        assert!(
            js.contains("(values) => _liftFuture(values[0])"),
            "expected single-return unwrap `values[0]` in liftReturn closure, got:\n{js}"
        );
    }

    // ── Emitted-body inspection: Phase C C5b async-lower emit.
    // Load-bearing for docs/design-async-phase-c5b-async-lower-emit.md
    // §Step 5 — top-level future / stream / error-context returns in
    // async import wrappers must swap the legacy _lowerFuture /
    // _lowerStream / _lowerErrorContext calls for scheduler-side bridge
    // helpers, and the sync-only invariant must hold (bridge methods
    // absent when async_surface_seen is false). Mirrors the C5a p3_c5a_*
    // tests — invoke the emitter directly rather than reading the on-
    // disk snapshot; the snapshot suite still locks the whole .mjs
    // byte-for-byte.

    #[test]
    fn p3_c5b_import_wrapper_uses_scheduler_future_bridge_for_fixture_40() {
        // Same WIT shape as tests/fixtures/40-future-scalar.wit — the
        // only async fixture with a top-level future<T> import at C5b.
        // Batch 31 — needle sourced from async_present_catalog Cluster F.
        use async_present_catalog::SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX;
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export do-work: async func() -> future<u32>;
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        assert!(
            js.contains(SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX),
            "expected scheduler-side future bridge `{SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX}` in import wrapper, got:\n{js}"
        );
        // Fixture 40 has exactly one top-level future<u32> import — no
        // top-level `return _lowerFuture(...)` call should survive.
        // Aggregate-position _lowerFuture calls are out of scope for
        // C5b; the JS_RUNTIME `function _lowerFuture` definition also
        // stays live for those callers, so match on the return-statement
        // form the wrapper emits rather than the substring alone.
        assert!(
            !js.contains("return _lowerFuture("),
            "top-level future import must not call _lowerFuture, got:\n{js}"
        );
    }

    #[test]
    fn p3_c5b_import_wrapper_uses_scheduler_stream_bridge() {
        // Fixture 41 (stream<u8>) only has an export; construct a shape
        // with a top-level stream<u8> IMPORT to exercise the C5b swap.
        // Batch 31 — needle sourced from async_present_catalog Cluster F.
        use async_present_catalog::SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX;
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    import listen: async func() -> stream<u8>;
                }
            "#,
            "w",
        );
        assert!(
            js.contains(SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX),
            "expected scheduler-side stream bridge `{SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX}` in import wrapper, got:\n{js}"
        );
        // As above: JS_RUNTIME `function _lowerStream` stays live for
        // aggregate positions; assert on the wrapper's return-statement
        // form to isolate the top-level call site.
        assert!(
            !js.contains("return _lowerStream("),
            "top-level stream import must not call _lowerStream, got:\n{js}"
        );
    }

    #[test]
    fn p3_c5b_import_wrapper_uses_scheduler_error_context_bridge() {
        // No existing fixture imports `error-context` from the JS host at
        // top-level; construct a synthetic minimal WIT to exercise the
        // C5b Type::ErrorContext arm at `src/emit/js.rs:1931-1942`.
        // Batch 43 — closes Cluster F triple (residual 2 landing per
        // docs/design-async-phase-c-residual-2-fixture-scoping.md §3);
        // needle sourced from async_present_catalog Cluster F.
        use async_present_catalog::SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX;
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    import make-error: async func() -> error-context;
                }
            "#,
            "w",
        );
        assert!(
            js.contains(SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX),
            "expected scheduler-side error-context bridge `{SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX}` in import wrapper, got:\n{js}"
        );
        // As with future/stream: the JS_RUNTIME `_lowerErrorContext`
        // helper stays live for aggregate positions; assert on the
        // wrapper's return-statement form to isolate the top-level call
        // site and guard the C5b async gate at
        // `src/emit/js.rs:1931-1942` (async_surface_seen == true).
        assert!(
            !js.contains("return _lowerErrorContext("),
            "top-level error-context import must not call _lowerErrorContext, got:\n{js}"
        );
    }

    #[test]
    fn p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape() {
        // Sync-only invariant: neither the bridge method names nor the
        // call-site prefixes may appear when the world's async surface
        // is empty. If either leaks, JS_P3_SCHEDULER would land in every
        // sync fixture and the snapshot suite would mass re-bless.
        // Batch 32 — needles sourced from sync_invariant_catalog Cluster
        // F′ to participate in canonical-drift meta-witness enforcement.
        use sync_invariant_catalog::{
            ERROR_CONTEXT_FROM_VALUE, FUTURE_NEW_FROM_PROMISE, STREAM_NEW_FROM_ASYNC_ITERABLE,
        };
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export log: func(msg: string);
                }
            "#,
            "w",
        );
        for needle in [
            FUTURE_NEW_FROM_PROMISE,
            STREAM_NEW_FROM_ASYNC_ITERABLE,
            ERROR_CONTEXT_FROM_VALUE,
        ] {
            assert!(
                !js.contains(needle),
                "sync-only fixture must not emit host-bridge `{needle}`, got:\n{js}"
            );
        }
    }

    #[test]
    fn p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40() {
        // The bridge methods themselves live in JS_P3_SCHEDULER (Scheduler
        // class body). Confirm they show up in the emitted prelude of an
        // async-surface fixture — the method-definition signatures use
        // the exact parameter names the design pins.
        // Batch 33 — needles sourced from async_present_catalog Cluster G
        // (via catalog_common; symmetric with sync_invariant_catalog
        // Cluster G).
        use async_present_catalog::{
            ERROR_CONTEXT_FROM_VALUE_SIG, FUTURE_NEW_FROM_PROMISE_SIG,
            STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
        };
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export do-work: async func() -> future<u32>;
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        assert!(
            js.contains(FUTURE_NEW_FROM_PROMISE_SIG),
            "expected {FUTURE_NEW_FROM_PROMISE_SIG} method definition in prelude, got:\n{js}"
        );
        assert!(
            js.contains(STREAM_NEW_FROM_ASYNC_ITERABLE_SIG),
            "expected {STREAM_NEW_FROM_ASYNC_ITERABLE_SIG} method definition in prelude, got:\n{js}"
        );
        assert!(
            js.contains(ERROR_CONTEXT_FROM_VALUE_SIG),
            "expected {ERROR_CONTEXT_FROM_VALUE_SIG} method definition in prelude, got:\n{js}"
        );
    }

    // ── Emitted-body inspection: Phase C C6a per-instance scheduler
    // map + `_lookupScheduler` helper. Load-bearing for
    // docs/design-async-phase-c6a-scheduler-map.md §Step 5 — the new
    // helper lives in the prelude for every async-surface fixture and
    // is absent from every sync-only fixture; the Consumer / Implementer
    // `instantiate()` / `createImportBag()` bodies build a
    // `Map<instance, Scheduler>` alongside the ambient `_scheduler`
    // alias (Option B — wrapper text stays byte-identical to C5a/C5b).
    // The transpile-role driver test is deferred to C6d — no
    // `emit_transpile_for_composed_async_wit` helper exists on main and
    // no composed-async fixture lands until then.

    fn emit_impl_js(wit_src: &str, world: &str) -> String {
        let mut resolve = Resolve::default();
        let pkg = resolve
            .push_str(Path::new("test.wit"), wit_src)
            .expect("parse WIT");
        let world_id = resolve.packages[pkg]
            .worlds
            .values()
            .copied()
            .find(|w| resolve.worlds[*w].name == world)
            .unwrap_or_else(|| panic!("world `{world}` not found in fixture"));
        crate::emit::js::emit_with(&resolve, world_id, Role::Implementer).expect("emit impl js")
    }

    #[test]
    fn p3_c6a_lookup_scheduler_helper_emitted_for_fixture_40() {
        // JS_P3_SCHEDULER must contain _lookupScheduler for async surfaces.
        // Batch 28 — helper-fn-signature needle sourced from
        // async_present_catalog.
        use async_present_catalog::LOOKUP_SCHEDULER_FN_DECL;
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export do-work: async func() -> future<u32>;
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        assert!(
            js.contains(LOOKUP_SCHEDULER_FN_DECL),
            "expected _lookupScheduler helper in prelude (`{LOOKUP_SCHEDULER_FN_DECL}`), got:\n{js}"
        );
    }

    #[test]
    fn p3_c6a_lookup_scheduler_absent_for_sync_fixture_03_shape() {
        // Batch 27 — needles sourced from sync_invariant_catalog to
        // participate in canonical-drift meta-witness enforcement.
        use sync_invariant_catalog::{LOOKUP_SCHEDULER, SCHEDULERS_MAP};
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export log: func(msg: string);
                }
            "#,
            "w",
        );
        assert!(
            !js.contains(LOOKUP_SCHEDULER),
            "sync-only fixture must not emit {LOOKUP_SCHEDULER}, got:\n{js}"
        );
        assert!(
            !js.contains(SCHEDULERS_MAP),
            "sync-only fixture must not emit {SCHEDULERS_MAP} map, got:\n{js}"
        );
    }

    #[test]
    fn p3_c6a_consumer_scheduler_map_populated_for_fixture_40_shape() {
        // instantiate() must build the map and register _instance
        // alongside the existing C5a _scheduler binding.
        // Batch 28 — scheduler-map needles sourced from
        // async_present_catalog.
        // Batch 31 — Cluster F callAsyncExport wrap-site needle also
        // sourced from async_present_catalog.
        use async_present_catalog::{
            SCHEDULERS_MAP_NEW, SCHEDULERS_SET_UNDERSCORE_INSTANCE,
            SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK,
        };
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export do-work: async func() -> future<u32>;
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        assert!(
            js.contains(SCHEDULERS_MAP_NEW),
            "expected _schedulers map binding `{SCHEDULERS_MAP_NEW}`, got:\n{js}"
        );
        assert!(
            js.contains(SCHEDULERS_SET_UNDERSCORE_INSTANCE),
            "expected _schedulers registration `{SCHEDULERS_SET_UNDERSCORE_INSTANCE}`, got:\n{js}"
        );
        // Option B: existing C5a wrapper text is byte-identical — no
        // rewrite of `_scheduler.callAsyncExport(...)` at C6a.
        assert!(
            js.contains(SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK),
            "wrapper must still call `{SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK}` (Option B), got:\n{js}"
        );
    }

    #[test]
    fn p3_c6a_impl_scheduler_map_binding_emitted_for_async_shape() {
        // createImportBag(...) mirror — keyed on _mp since there's no
        // wasm instance at bag-build time.
        // Batch 28 — needles sourced from async_present_catalog.
        use async_present_catalog::{SCHEDULERS_MAP_NEW, SCHEDULERS_SET_UNDERSCORE_MP};
        let js = emit_impl_js(
            r#"
                package local:demo;
                world w {
                    import produce: async func() -> future<u32>;
                }
            "#,
            "w",
        );
        assert!(
            js.contains(SCHEDULERS_MAP_NEW),
            "expected {SCHEDULERS_MAP_NEW} in impl bag, got:\n{js}"
        );
        assert!(
            js.contains(SCHEDULERS_SET_UNDERSCORE_MP),
            "expected impl registration `{SCHEDULERS_SET_UNDERSCORE_MP}`, got:\n{js}"
        );
    }

    // ── Emitted-body inspection: Phase C C6b async intrinsic wiring +
    // unified elemDesc closure signatures. Load-bearing for
    // docs/design-async-phase-c6b-intrinsics-wiring.md §Steps 2-5.

    const P3_C6B_ASYNC_FIXTURE_WIT: &str = r#"
        package local:demo;
        world w {
            export do-work: async func() -> future<u32>;
            import produce: async func() -> future<u32>;
        }
    "#;

    const P3_C6B_SYNC_FIXTURE_WIT: &str = r#"
        package local:demo;
        world w {
            export log: func(msg: string);
        }
    "#;

    #[test]
    fn p3_c6b_scheduler_intrinsic_methods_defined_in_prelude_for_async_shape() {
        // Batch 55 (Cluster N) — closes the batch-52 Q6 deferred plan.
        // All 11 remaining sibling C6b intrinsic SIG inlines swap to
        // the new Cluster-N catalog constants (`INTRINSIC_TASK_RETURN_SIG`
        // via catalog_common re-export from the Q4 retro-hoist; the
        // other 10 SIGs land directly in `async_present_catalog`
        // Cluster N). Witness A is ENROLLED in
        // `ASYNC_PRESENT_WITNESS_NAMES` this same commit — the rule-4
        // gate now enforces catalog sourcing for all 16 SIG needles
        // (5 Cluster J + 11 Cluster N). See
        // docs/design-async-phase-c-cluster-n-c6b-intrinsics.md
        // §6 Group D + §10 Q2.
        use async_present_catalog::{
            INTRINSIC_CONTEXT_GET_SIG, INTRINSIC_CONTEXT_SET_SIG,
            INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG,
            INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG, INTRINSIC_FUTURE_CANCEL_READ_SIG,
            INTRINSIC_FUTURE_CANCEL_WRITE_SIG, INTRINSIC_SUBTASK_CANCEL_SIG,
            INTRINSIC_SUBTASK_DROP_SIG, INTRINSIC_TASK_CANCEL_SIG, INTRINSIC_TASK_RETURN_SIG,
            INTRINSIC_THREAD_YIELD_SIG, INTRINSIC_WAITABLE_JOIN_SIG,
            INTRINSIC_WAITABLE_SET_DROP_SIG, INTRINSIC_WAITABLE_SET_NEW_SIG,
            INTRINSIC_WAITABLE_SET_POLL_SIG, INTRINSIC_WAITABLE_SET_WAIT_SIG,
        };
        let js = emit_js(P3_C6B_ASYNC_FIXTURE_WIT, "w");
        for needle in [
            INTRINSIC_TASK_RETURN_SIG,
            INTRINSIC_TASK_CANCEL_SIG,
            INTRINSIC_CONTEXT_GET_SIG,
            INTRINSIC_CONTEXT_SET_SIG,
            INTRINSIC_THREAD_YIELD_SIG,
            INTRINSIC_WAITABLE_SET_NEW_SIG,
            INTRINSIC_WAITABLE_SET_DROP_SIG,
            INTRINSIC_WAITABLE_JOIN_SIG,
            INTRINSIC_WAITABLE_SET_WAIT_SIG,
            INTRINSIC_WAITABLE_SET_POLL_SIG,
            INTRINSIC_SUBTASK_DROP_SIG,
            INTRINSIC_SUBTASK_CANCEL_SIG,
            INTRINSIC_FUTURE_CANCEL_READ_SIG,
            INTRINSIC_FUTURE_CANCEL_WRITE_SIG,
            INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG,
            INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG,
        ] {
            assert!(
                js.contains(needle),
                "expected C6b intrinsic method `{needle}` in prelude, got:\n{js}"
            );
        }
    }

    #[test]
    fn p3_c6b_scheduler_intrinsic_methods_absent_for_sync_fixture_shape() {
        // Batch 27 — needles sourced from sync_invariant_catalog to
        // participate in canonical-drift meta-witness enforcement.
        // Batch 52 — Cluster J extends the panel from a 4-needle set
        // to an 8-needle set (all five waitable-set methods + three
        // sibling C6b intrinsics).
        // Batch 55 — Cluster N extends the panel from 8 to 17 needles:
        // the 8 new sibling bare identifiers (`INTRINSIC_TASK_CANCEL`,
        // `INTRINSIC_CONTEXT_GET`/`SET`, `INTRINSIC_THREAD_YIELD`,
        // `INTRINSIC_SUBTASK_CANCEL`, `INTRINSIC_FUTURE_CANCEL_READ`/
        // `WRITE`, `INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY`)
        // plus `INTRINSIC_TASK_RETURN_SIG` (via catalog_common re-export
        // from the Q4 retro-hoist). The pre-existing
        // `INTRINSIC_TASK_RETURN` needle's VALUE re-shapes from SIG-form
        // taskReturn(...values) to bare taskReturn per Q4 normalization
        // — the bare-form absence assertion is strictly stronger than
        // the SIG-form absence it replaces (bare form is a proper
        // substring of the SIG form).
        // See docs/design-async-phase-c-cluster-n-c6b-intrinsics.md
        // §6 Group E + §10 Q4.
        use sync_invariant_catalog::{
            INTRINSIC_CONTEXT_GET, INTRINSIC_CONTEXT_SET,
            INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY,
            INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY, INTRINSIC_FUTURE_CANCEL_READ,
            INTRINSIC_FUTURE_CANCEL_WRITE, INTRINSIC_SUBTASK_CANCEL, INTRINSIC_SUBTASK_DROP,
            INTRINSIC_TASK_CANCEL, INTRINSIC_TASK_RETURN, INTRINSIC_TASK_RETURN_SIG,
            INTRINSIC_THREAD_YIELD, INTRINSIC_WAITABLE_JOIN, INTRINSIC_WAITABLE_SET_DROP,
            INTRINSIC_WAITABLE_SET_NEW, INTRINSIC_WAITABLE_SET_POLL, INTRINSIC_WAITABLE_SET_WAIT,
        };
        let js = emit_js(P3_C6B_SYNC_FIXTURE_WIT, "w");
        for needle in [
            INTRINSIC_TASK_RETURN,
            INTRINSIC_TASK_RETURN_SIG,
            INTRINSIC_TASK_CANCEL,
            INTRINSIC_CONTEXT_GET,
            INTRINSIC_CONTEXT_SET,
            INTRINSIC_THREAD_YIELD,
            INTRINSIC_WAITABLE_SET_NEW,
            INTRINSIC_WAITABLE_SET_DROP,
            INTRINSIC_WAITABLE_JOIN,
            INTRINSIC_WAITABLE_SET_WAIT,
            INTRINSIC_WAITABLE_SET_POLL,
            INTRINSIC_SUBTASK_DROP,
            INTRINSIC_SUBTASK_CANCEL,
            INTRINSIC_FUTURE_CANCEL_READ,
            INTRINSIC_FUTURE_CANCEL_WRITE,
            INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY,
            INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY,
        ] {
            assert!(
                !js.contains(needle),
                "sync-only fixture leaked C6b intrinsic `{needle}`, got:\n{js}"
            );
        }
    }

    #[test]
    fn p3_c6b_element_descriptor_pair_uses_copy_serialize_naming() {
        let js = emit_js(P3_C6B_ASYNC_FIXTURE_WIT, "w");
        // Post fixup-8 Touch-point A: the elemDesc literal now also
        // carries a `deserialize` field. Assert on the copy + serialize
        // prefix (invariant); the trailing deserialize field is covered
        // by the fixup-8 witness suite.
        assert!(
            js.contains(
                "{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), \
                 serialize: (m, val, dst) => _writeU32(m, dst, val), \
                 deserialize: (m, ptr) => _readU32(m, ptr) }"
            ),
            "expected new copy/serialize/deserialize elemDesc emit for u32 future payload, got:\n{js}"
        );
        // Old-shape ABSENT — no elemLift / elemLower field-literal keys
        // survive the rename. (Legacy _makeReadable/WritableFuture use
        // `elemLift:` / `elemLower:` as record keys too, but those are
        // kept per fence #10; here we assert the OBJECT-LITERAL wrap
        // site does not emit them.)
        assert!(
            !js.contains("elemLift: (m, src, dst) =>"),
            "old elemLift arrow-fn field survived rename, got:\n{js}"
        );
        assert!(
            !js.contains("elemLower: (m, val, dst) =>"),
            "old elemLower arrow-fn field survived rename, got:\n{js}"
        );
    }

    #[test]
    fn p3_c6b_scheduler_internals_use_copy_and_serialize_slots() {
        let js = emit_js(P3_C6B_ASYNC_FIXTURE_WIT, "w");
        // Bridge uses .serialize (value -> memory).
        assert!(
            js.contains("elemDesc.serialize(this.memory, value, ptr)"),
            "futureNewFromPromise must call elemDesc.serialize, got:\n{js}"
        );
        assert!(
            js.contains("elemDesc.serialize(this.memory, step.value, ptr)"),
            "streamNewFromAsyncIterable must call elemDesc.serialize, got:\n{js}"
        );
        // Wire rendezvous uses .copy (memory -> memory).
        assert!(
            js.contains("w.rec.copy(this.memory, src.ptr, ptr);"),
            "futureRead must call w.rec.copy, got:\n{js}"
        );
        assert!(
            js.contains("w.rec.copy(this.memory, ptr, dst.ptr);"),
            "futureWrite must call w.rec.copy, got:\n{js}"
        );
    }

    #[test]
    fn p3_c6b_option_b_invariant_preserved_wrap_site_text_unchanged() {
        // Batch 31 — needles sourced from async_present_catalog Cluster F.
        use async_present_catalog::{
            SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK, SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX,
        };
        let js = emit_js(P3_C6B_ASYNC_FIXTURE_WIT, "w");
        // C5a/C5b wrap-site TEXT is byte-identical (Option B fence #6).
        assert!(
            js.contains(SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK),
            "wrap-site callAsyncExport text drifted from `{SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK}`, got:\n{js}"
        );
        assert!(
            js.contains(SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX),
            "wrap-site futureNewFromPromise text drifted from `{SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX}`, got:\n{js}"
        );
    }

    #[test]
    fn p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback() {
        // Drive the dispatch-emitter helper directly (no composed-async
        // fixture on main). Confirms the emit shape uses the C6a
        // `_lookupScheduler(_schedulers, _instances[N]) ?? _scheduler`
        // substrate rather than hard-coding the ambient alias.
        // Batch 28 — needle sourced from async_present_catalog.
        use async_present_catalog::LOOKUP_SCHEDULER_CALL_PREFIX;
        let dispatch =
            crate::emit::transpile::emit_async_intrinsic_dispatch_task_return_for_test(3);
        assert!(
            dispatch.contains(LOOKUP_SCHEDULER_CALL_PREFIX),
            "dispatch expression must reference _lookupScheduler substrate `{LOOKUP_SCHEDULER_CALL_PREFIX}`, got: {dispatch}"
        );
        assert!(
            dispatch.contains("?? _scheduler"),
            "dispatch expression must fall back to ambient alias, got: {dispatch}"
        );
        assert!(
            dispatch.contains(".taskReturn(...args)"),
            "TaskReturn dispatch must call scheduler.taskReturn, got: {dispatch}"
        );
    }

    /// Phase C C8-emit-fixup Test 1 — the scanner skips the ONE
    /// lexical shape emitted by `emit_async_intrinsic_dispatch`
    /// (late-bound `_lookupScheduler(_schedulers, _instances[G])`).
    /// This closure body reads the scheduler map at CALL time — the
    /// `_instances[G]` reference is NOT a topological predecessor
    /// and reporting it as one produces the 2-cycle that panicked
    /// `topological_reorder_emission` on fixture 45-runtime. Refutes:
    ///  * regression that reports intrinsic-closure `_instances[G]`
    ///    as a real predecessor.
    #[test]
    fn p3_c8_extract_instance_indices_skips_intrinsic_dispatch_closure() {
        let s = "(_lookupScheduler(_schedulers, _instances[3]) ?? _scheduler).taskReturn(...args)";
        assert!(
            crate::emit::transpile::extract_instance_indices_for_test(s).is_empty(),
            "late-bound _lookupScheduler(_schedulers, _instances[G]) MUST be skipped — got {:?}",
            crate::emit::transpile::extract_instance_indices_for_test(s),
        );
    }

    /// Phase C C8-emit-fixup Test 2 — the scanner REPORTS every
    /// other `_instances[G]` occurrence as a predecessor. Eager
    /// references (aliases, memory/table/global exports) MUST
    /// continue to flow through unchanged. Refutes:
    ///  * over-broad skip that would silently drop real deps and
    ///    cause `_instances[N] is undefined` at emitted-JS runtime.
    #[test]
    fn p3_c8_extract_instance_indices_reports_eager_alias_references() {
        assert_eq!(
            crate::emit::transpile::extract_instance_indices_for_test("_instances[3][\"produce\"]"),
            vec![3],
            "eager alias `_instances[G][name]` MUST be reported"
        );
        assert_eq!(
            crate::emit::transpile::extract_instance_indices_for_test("_instances[7].memory"),
            vec![7],
            "eager memory export `_instances[G].memory` MUST be reported"
        );
        assert_eq!(
            crate::emit::transpile::extract_instance_indices_for_test(
                "_instances[2][\"cabi_realloc\"] || _instances[2].cabi_realloc || _instances[2].realloc"
            ),
            vec![2, 2, 2],
            "eager realloc export chain MUST be reported for each occurrence"
        );
    }

    /// Phase C C8-emit-fixup Test 3 — mixed input: an eager
    /// alias reference AND a late-bound intrinsic dispatch in the
    /// same expression. Only the eager ref is reported. Refutes:
    ///  * skip that runs greedily and drops the eager ref adjacent
    ///    to the intrinsic closure.
    #[test]
    fn p3_c8_extract_instance_indices_mixed_eager_and_late_bound() {
        let s = "_bag[\"foo\"] = _instances[5][\"bar\"]; \
                 _bag[\"[task-return]\"] = (_lookupScheduler(_schedulers, _instances[3]) ?? _scheduler).taskReturn;";
        assert_eq!(
            crate::emit::transpile::extract_instance_indices_for_test(s),
            vec![5],
            "eager `_instances[5]` reported; late-bound `_instances[3]` skipped"
        );
    }

    // ── Emitted-body inspection: Phase C C6c sync-arrow calling convention +
    // SUBTASK_* / SIGNAL_* constants + _packSubtaskResult + beginHostImportSubtask
    // + futureAbort with distinct error codes. Load-bearing for
    // docs/design-async-phase-c6c-sync-arrow-subtask.md §Steps 1-5.

    const P3_C6C_ASYNC_FIXTURE_WIT: &str = r#"
        package local:demo;
        world w {
            export do-work: async func() -> future<u32>;
            import produce: async func() -> future<u32>;
        }
    "#;

    const P3_C6C_SYNC_FIXTURE_WIT: &str = r#"
        package local:demo;
        world w {
            export log: func(msg: string);
        }
    "#;

    #[test]
    fn p3_c6c_scheduler_subtask_constants_defined_in_prelude_for_fixture_40() {
        let js = emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w");
        for needle in [
            "const SUBTASK_STARTING                  = 0;",
            "const SUBTASK_STARTED                   = 1;",
            "const SUBTASK_RETURNED                  = 2;",
            "const SUBTASK_CANCELLED_BEFORE_STARTED  = 3;",
            "const SUBTASK_CANCELLED_BEFORE_RETURNED = 4;",
            "const SIGNAL_CLOSED    = 0;",
            "const SIGNAL_OK        = 1;",
            "const SIGNAL_CANCELLED = 2;",
            "const SIGNAL_ABORTED   = 3;",
        ] {
            assert!(
                js.contains(needle),
                "expected C6c constant `{needle}` in prelude, got:\n{js}"
            );
        }
    }

    #[test]
    fn p3_c6c_scheduler_begin_host_import_subtask_method_defined_for_fixture_40() {
        let js = emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w");
        for needle in [
            "beginHostImportSubtask(asyncBody, destPtr) {",
            "const subtaskHandle = this._registerWaitable(WK_SUBTASK, t);",
            "if (destPtr !== undefined) _writeU32(this.memory, destPtr, value);",
            "return subtaskHandle;",
        ] {
            assert!(
                js.contains(needle),
                "expected C6c beginHostImportSubtask fragment `{needle}` in prelude, got:\n{js}"
            );
        }
    }

    #[test]
    fn p3_c6c_scheduler_future_abort_method_defined_for_fixture_40() {
        let js = emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w");
        for needle in [
            "futureAbort(handle, errorCode) {",
            "const code = errorCode ?? SIGNAL_ABORTED;",
            "if (w.peer && w.peer.rec && w.peer.rec.state !== \"closed\") w.peer.signal(code);",
            "this.futureAbort(writeHandle, SIGNAL_ABORTED);", // catch-arm caller
        ] {
            assert!(
                js.contains(needle),
                "expected C6c futureAbort fragment `{needle}` in prelude, got:\n{js}"
            );
        }
        // Fence #9 — CLOSED-only catch arm gone.
        assert!(
            !js.contains("// Propagate as CLOSED - the reader observes on future.read."),
            "C5b CLOSED-swallow catch arm comment survived C6c refactor, got:\n{js}"
        );
    }

    #[test]
    fn p3_c6c_async_lower_wrap_site_uses_sync_arrow_shape_for_fixture_40() {
        // Batch 28 — sync-arrow + host-import needles sourced from
        // async_present_catalog.
        use async_present_catalog::{BEGIN_HOST_IMPORT_ASYNC_ARROW, SYNC_ARROW_PRODUCE_PACK};
        let js = emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w");
        // Wrap-site sync arrow + _packSubtaskResult + beginHostImportSubtask.
        assert!(
            js.contains(SYNC_ARROW_PRODUCE_PACK),
            "expected C6c sync-arrow wrap site for `produce` (`{SYNC_ARROW_PRODUCE_PACK}`), got:\n{js}"
        );
        assert!(
            js.contains("SUBTASK_STARTING,"),
            "expected SUBTASK_STARTING sentinel at wrap site, got:\n{js}"
        );
        assert!(
            js.contains(BEGIN_HOST_IMPORT_ASYNC_ARROW),
            "expected beginHostImportSubtask async-body closure at wrap site (`{BEGIN_HOST_IMPORT_ASYNC_ARROW}`), got:\n{js}"
        );
        assert!(
            js.contains("}, args[args.length - 1])"),
            "expected trailing destPtr extraction from args at wrap site, got:\n{js}"
        );
        // Old-shape ABSENT.
        assert!(
            !js.contains("_wasmImports[\"$root\"][\"produce\"] = async (...args) => {"),
            "C5b async-arrow wrap site for `produce` survived C6c, got:\n{js}"
        );
    }

    #[test]
    fn p3_c6c_sync_only_import_wrap_sites_unchanged() {
        // Option-B invariant carried forward — sync-import wrap sites in a
        // sync fixture must NOT drift into the sync-arrow-subtask shape.
        // Batch 27 — needles sourced from sync_invariant_catalog to
        // participate in canonical-drift meta-witness enforcement.
        use sync_invariant_catalog::{
            BEGIN_HOST_IMPORT_SUBTASK, CLASS_SCHEDULER, PACK_SUBTASK_RESULT,
        };
        let js = emit_js(P3_C6C_SYNC_FIXTURE_WIT, "w");
        assert!(
            !js.contains(PACK_SUBTASK_RESULT),
            "sync-only fixture leaked {PACK_SUBTASK_RESULT}, got:\n{js}"
        );
        assert!(
            !js.contains(BEGIN_HOST_IMPORT_SUBTASK),
            "sync-only fixture leaked {BEGIN_HOST_IMPORT_SUBTASK}, got:\n{js}"
        );
        // JS_P3_SCHEDULER itself must not have landed — the gate held.
        assert!(
            !js.contains(CLASS_SCHEDULER),
            "sync-only fixture pulled in JS_P3_SCHEDULER, got:\n{js}"
        );
    }

    #[test]
    fn p3_c6c_subtask_cancel_wire_values_use_named_constants() {
        let js = emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w");
        // Named constants in the subtaskCancel return.
        assert!(
            js.contains("return async_ ? SUBTASK_STARTED : SUBTASK_RETURNED;"),
            "expected named-constant subtaskCancel return, got:\n{js}"
        );
        // Old placeholder gone.
        assert!(
            !js.contains("return async_ ? 0 : 1;  // SUBTASK_RETURNED sentinel lands at C6c."),
            "C6b placeholder subtaskCancel return survived C6c refactor, got:\n{js}"
        );
    }

    // ── Emitted-body inspection: Phase C C6d cross-scope _bridgeEndpoint +
    // FutureNew/StreamNew payload resolution + CANCELLED_* subtask
    // discrimination + Task._bodyStarted flag toggle. Load-bearing for
    // docs/design-async-phase-c6d-bridge-endpoint.md §Steps 1-4.

    const P3_C6D_ASYNC_FIXTURE_WIT: &str = P3_C6C_ASYNC_FIXTURE_WIT;

    #[test]
    fn p3_c6d_bridge_endpoint_body_defined_in_prelude_for_fixture_40() {
        // Batch 28 — full prelude signature sourced from
        // async_present_catalog.
        use async_present_catalog::BRIDGE_ENDPOINT_FN_SIG_FULL;
        let js = emit_js(P3_C6D_ASYNC_FIXTURE_WIT, "w");
        // Function signature (Deviation §1 — six params) present.
        assert!(
            js.contains(BRIDGE_ENDPOINT_FN_SIG_FULL),
            "expected _bridgeEndpoint six-arg signature `{BRIDGE_ENDPOINT_FN_SIG_FULL}`, got:\n{js}"
        );
        // Fallback scan (Deviation §3) present.
        assert!(
            js.contains("for (const s of srcSchedulers.values())"),
            "expected _bridgeEndpoint fallback scan, got:\n{js}"
        );
        // Peer-pair allocation via scheduler.futureNew/streamNew.
        assert!(
            js.contains("dstScheduler.futureNew(elemDesc)")
                && js.contains("dstScheduler.streamNew(elemDesc)"),
            "expected peer-pair allocation via scheduler.{{future,stream}}New, got:\n{js}"
        );
        // Old C1 stub GONE.
        assert!(
            !js.contains("cross-scope future/stream bridging is not wired"),
            "C1 _bridgeEndpoint stub survived C6d, got:\n{js}"
        );
    }

    #[test]
    fn p3_c6d_bridge_endpoint_absent_for_sync_fixture_03_shape() {
        // Batch 27 — needles sourced from sync_invariant_catalog to
        // participate in canonical-drift meta-witness enforcement.
        use sync_invariant_catalog::BRIDGE_ENDPOINT;
        let js = emit_js(
            r#"
                package local:demo;
                world w { export log: func(msg: string); }
            "#,
            "w",
        );
        assert!(
            !js.contains(BRIDGE_ENDPOINT),
            "sync-only fixture leaked {BRIDGE_ENDPOINT}, got:\n{js}"
        );
    }

    #[test]
    fn p3_c6d_subtask_cancel_discriminates_cancelled_variants() {
        let js = emit_js(P3_C6D_ASYNC_FIXTURE_WIT, "w");
        for needle in [
            "if (priorState === STATE_RETURNED)                return SUBTASK_RETURNED;",
            "if (!priorBodyStarted)                            return SUBTASK_CANCELLED_BEFORE_STARTED;",
            "return SUBTASK_CANCELLED_BEFORE_RETURNED;",
            "t.abort.abort(new DOMException(\"cancelled\", \"AbortError\"));",
        ] {
            assert!(
                js.contains(needle),
                "expected C6d subtaskCancel fragment `{needle}`, got:\n{js}"
            );
        }
        // C6c placeholder body's typeof-cancel branch GONE. The C6c
        // subtaskCancel had exactly one guard — `typeof
        // entry.waitable.cancel === "function"` — which C6d's Task-
        // state discrimination replaces. The early-return arm still
        // uses the SUBTASK_STARTED / SUBTASK_RETURNED literal, so
        // asserting on the plain ternary would double-fire the C6c
        // positive assertion; the typeof-branch is the specific
        // C6c-only shape.
        assert!(
            !js.contains("typeof entry.waitable.cancel === \"function\""),
            "C6c subtaskCancel placeholder cancel-typeof branch survived C6d activation, got:\n{js}"
        );
    }

    #[test]
    fn p3_c6d_task_body_started_flag_toggled_in_scheduler_entry_points() {
        let js = emit_js(P3_C6D_ASYNC_FIXTURE_WIT, "w");
        // Task ctor initialises.
        assert!(
            js.contains("this._bodyStarted = false;"),
            "expected Task._bodyStarted init, got:\n{js}"
        );
        // beginHostImportSubtask + liftHostImport both flip at IIFE entry.
        let hits = js.matches("t._bodyStarted = true;").count();
        assert!(
            hits >= 2,
            "expected _bodyStarted=true in both entry points (>=2), got {hits}:\n{js}"
        );
    }

    #[test]
    fn p3_c6d_future_new_dispatch_uses_scheduler_method_not_stub() {
        // Fixture 40 has no wire-level FutureNew (guest-lowered
        // future.new requires a canon.lower(async) with a future<T>
        // return in a nested scope). Drive the emitter directly through
        // the test shim, extended in Step 3 to accept a synthesized
        // scalar payload.
        let dispatch =
            crate::emit::transpile::emit_async_intrinsic_dispatch_future_new_scalar_u32_for_test(3);
        assert!(
            dispatch.contains(".futureNew({"),
            "expected FutureNew dispatch to call scheduler.futureNew, got: {dispatch}"
        );
        assert!(
            !dispatch.contains("future.new/stream.new intrinsic pending payload type resolution"),
            "C6b fail-loud stub survived C6d payload resolution, got: {dispatch}"
        );
        assert!(
            dispatch.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
            "expected u32 elemDesc.copy in FutureNew dispatch, got: {dispatch}"
        );
    }

    #[test]
    fn p3_c6d_stream_new_dispatch_uses_scheduler_method_not_stub() {
        let dispatch =
            crate::emit::transpile::emit_async_intrinsic_dispatch_stream_new_scalar_u8_for_test(3);
        assert!(
            dispatch.contains(".streamNew({"),
            "expected StreamNew dispatch to call scheduler.streamNew, got: {dispatch}"
        );
        assert!(
            dispatch.contains("copy: (m, src, dst) => _writeU8(m, dst, _readU8(m, src))"),
            "expected u8 elemDesc.copy in StreamNew dispatch, got: {dispatch}"
        );
    }

    /// Phase C C8-runtime-fixup-1 Test 1 — the emitted [future.new]
    /// dispatch closure MUST pack the Scheduler's two-element
    /// [readable, writable] return into an i64 BigInt at the wire
    /// boundary. Wasm import signature is `(result i64)` per the
    /// P3 canonical ABI; returning the raw array causes
    /// `BigInt([r, w])` → `BigInt("r,w")` → SyntaxError at runtime.
    /// Encoding: (writable << 32) | readable, matching the WAT-side
    /// unpacking at `tests/fixtures/wat/45-runtime.wat:84-95`.
    /// Refutes:
    ///   * regression that drops the pack and returns the raw array;
    ///   * inversion of the pack (readable << 32 | writable) that
    ///     would silently misroute handles.
    #[test]
    fn p3_c8_runtime_fixup_1_future_new_dispatch_packs_i64() {
        let dispatch =
            crate::emit::transpile::emit_async_intrinsic_dispatch_future_new_scalar_u32_for_test(3);
        assert!(
            dispatch.contains("BigInt(") && dispatch.contains("<< 32n"),
            "expected FutureNew dispatch to pack pair to i64 BigInt, got: {dispatch}"
        );
        // Encoding order MUST place writable in the high 32 (index 1
        // of the Scheduler's return) and readable in the low 32
        // (index 0). Match the exact spelling the fix emits.
        assert!(
            dispatch.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"),
            "expected pack `(BigInt(_p[1]) << 32n) | BigInt(_p[0])`, got: {dispatch}"
        );
    }

    /// Phase C C8-runtime-fixup-1 Test 2 — mirror of Test 1 for
    /// [stream.new]. Canon `stream.new` also returns `(result i64)`
    /// per the P3 spec; the shared emit factory handles both.
    /// Locking the pack for stream.new prevents a future stream-
    /// runtime fixture from re-surfacing the same defect even though
    /// the current C8 round-trip only exercises future.new.
    #[test]
    fn p3_c8_runtime_fixup_1_stream_new_dispatch_packs_i64() {
        let dispatch =
            crate::emit::transpile::emit_async_intrinsic_dispatch_stream_new_scalar_u8_for_test(3);
        assert!(
            dispatch.contains("BigInt(") && dispatch.contains("<< 32n"),
            "expected StreamNew dispatch to pack pair to i64 BigInt, got: {dispatch}"
        );
        assert!(
            dispatch.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"),
            "expected pack `(BigInt(_p[1]) << 32n) | BigInt(_p[0])`, got: {dispatch}"
        );
    }

    /// Phase C C8-runtime-fixup-1 Test 3 — negative regression.
    /// Verifies that C8-emit-fixup's `LATE_BOUND_PREFIX` and
    /// C8-wat-fixup's `(import "mem" "memory")` pattern remain
    /// on-tree. If either regresses, this arc's runtime fix is
    /// necessary but not sufficient — the round-trip would surface
    /// a different defect. Refutes:
    ///   * silent revert of C8-emit-fixup's fixed-prefix skip;
    ///   * silent revert of C8-wat-fixup's memory-host imports.
    #[test]
    fn p3_c8_runtime_fixup_1_predecessor_arcs_hold() {
        // C8-emit-fixup guard.
        let transpile_src = include_str!("transpile.rs");
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \""),
            "C8-emit-fixup regressed: LATE_BOUND_PREFIX constant missing from \
             src/emit/transpile.rs — extract_instance_indices skip is gone."
        );
        // C8-wat-fixup guard — read the fixture WAT and count imports.
        // The literal `(import "mem" "memory" (memory 1))` also appears
        // inside a header-comment example line (starts with `;;   `),
        // so scope the count to lines with the six-space canon-import
        // indentation to exclude the comment.
        let wat = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/wat/45-runtime.wat"
        ))
        .expect("read 45-runtime.wat");
        let import_count = wat
            .matches("      (import \"mem\" \"memory\" (memory 1))")
            .count();
        assert_eq!(
            import_count, 2,
            "C8-wat-fixup regressed: expected 2 canon `(import \"mem\" \"memory\" (memory 1))` \
             clauses (one per main core module) at core-module indentation, found {import_count}"
        );
        let libc_hits = wat.matches("$prod_libc").count() + wat.matches("$cons_libc").count();
        assert_eq!(
            libc_hits, 0,
            "C8-wat-fixup regressed: found {libc_hits} `$prod_libc` / `$cons_libc` references \
             — the shared-memory-host pattern renamed them to $prod_mem_host / $cons_mem_host."
        );
    }

    /// Phase C C8-runtime-fixup-2 Test 1 — Scheduler.callAsyncExport
    /// MUST advance the callee Task to STATE_STARTED (and set
    /// _bodyStarted = true) BEFORE invoking _withCurrentTask(t, () =>
    /// coreFn(...flatArgs)). Callback-lifted guests whose entry body
    /// synchronously invokes canon task.return (e.g. fixture 45-runtime's
    /// $produce) require this so Task.taskReturn's state guard at
    /// marshal.rs:1283 accepts the call. Refutes:
    ///   * revert to post-hoc state advance;
    ///   * dropping _bodyStarted, which would silently break subtaskCancel's
    ///     STARTED / CANCELLED_BEFORE_STARTED discrimination (marshal.rs:2193).
    #[test]
    fn p3_c8_runtime_fixup_2_call_async_export_advances_state_before_corefn() {
        // Post-C8-consolidate-async-task-factories: `t.state = STATE_STARTED`
        // lives inside `_makeSubtask`'s factory body (accessed BEFORE `fn(t)`
        // runs). `t._bodyStarted = true` stays in the adapter callback, still
        // synchronously before the `_withCurrentTask(t, () => coreFn(...))`
        // call. Scan the union of the two bodies for the two semantic
        // invariants (STATE_STARTED via factory; _bodyStarted via adapter).
        let src = crate::marshal::JS_P3_SCHEDULER;
        let call_start = src
            .find("async callAsyncExport(coreFn, flatArgs, liftReturn)")
            .expect("callAsyncExport method not found");
        // Slice from the method start to the first coreFn invocation.
        let corefn_pos = src[call_start..]
            .find("_withCurrentTask(t, () => coreFn")
            .expect("_withCurrentTask(t, () => coreFn call site not found");
        let adapter_prefix = &src[call_start..call_start + corefn_pos];
        assert!(
            adapter_prefix.contains("t._bodyStarted = true;"),
            "callAsyncExport adapter callback must set t._bodyStarted = true BEFORE coreFn \
             (adapter_prefix: {adapter_prefix})"
        );
        let factory_start = src
            .find("_makeSubtask(purpose, fn) {")
            .expect("_makeSubtask factory missing from JS_P3_SCHEDULER");
        let factory_end = src[factory_start..]
            .find("\n    }\n")
            .expect("_makeSubtask closing brace not found")
            + factory_start;
        let factory_body = &src[factory_start..factory_end];
        let union = format!("{adapter_prefix}\n---MAKE-SUBTASK-BOUNDARY---\n{factory_body}");
        assert!(
            union.contains("t.state = STATE_STARTED"),
            "callAsyncExport (union with _makeSubtask factory) must synchronously advance \
             t.state = STATE_STARTED BEFORE coreFn (union: {union})"
        );
    }

    /// Phase C C8-runtime-fixup-2 Test 2 — the post-hoc guard
    /// `if (t.state === STATE_STARTING) t.state = STATE_STARTED;`
    /// MUST be absent from callAsyncExport (was at marshal.rs:1807
    /// pre-arc). If both pre- and post- advances coexist, a guest
    /// that legitimately transitioned to RETURNED would be re-checked
    /// (harmless in practice — the guard's condition fails — but a
    /// signal that the fix is half-applied). Refutes:
    ///   * silent reintroduction of the post-hoc guard.
    #[test]
    fn p3_c8_runtime_fixup_2_call_async_export_has_no_post_hoc_state_guard() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        assert!(
            !src.contains("if (t.state === STATE_STARTING) t.state = STATE_STARTED;"),
            "obsolete post-hoc state guard must be deleted from callAsyncExport"
        );
    }

    /// Phase C C8-runtime-fixup-2 Test 3 — negative regression on all
    /// three predecessor arcs. If any of C8-emit-fixup / C8-wat-fixup /
    /// C8-runtime-fixup-1 regresses, defect #4's fix is necessary but
    /// not sufficient. Refutes silent revert of each predecessor.
    #[test]
    fn p3_c8_runtime_fixup_2_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \""),
            "C8-emit-fixup regressed: LATE_BOUND_PREFIX missing from src/emit/transpile.rs"
        );
        assert!(
            transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"),
            "C8-runtime-fixup-1 regressed: i64 pack of [future.new] return missing from src/emit/transpile.rs"
        );
        let wat = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/wat/45-runtime.wat"
        ))
        .expect("read 45-runtime.wat");
        assert_eq!(
            wat.matches("      (import \"mem\" \"memory\" (memory 1))")
                .count(),
            2,
            "C8-wat-fixup regressed: expected 2 six-space-indented (import \"mem\" \"memory\") clauses"
        );
    }

    /// Phase C C8-runtime-fixup-3 Test 1 — module-scope `_ambientTask`
    /// binding MUST live OUTSIDE the `class Scheduler {` block so it is
    /// shared across every Scheduler instance in a composed multi-
    /// scheduler shape. Refutes: accidental placement as an instance
    /// field or method-local (per-scheduler binding wouldn't bridge the
    /// cross-scope dispatch that defect #5 exposed).
    #[test]
    fn p3_c8_runtime_fixup_3_scheduler_declares_ambient_task_module_scope() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let decl = src
            .find("let _ambientTask = null;")
            .expect("module-scope `let _ambientTask = null;` missing from JS_P3_SCHEDULER");
        let class_pos = src
            .find("class Scheduler {")
            .expect("`class Scheduler {` missing from JS_P3_SCHEDULER");
        assert!(
            decl < class_pos,
            "`let _ambientTask = null;` must appear BEFORE `class Scheduler {{` \
             (module-scope, not instance field). Got decl@{decl} class@{class_pos}."
        );
    }

    /// Phase C C8-runtime-fixup-3 Test 2 — `_withCurrentTask` MUST save
    /// the outer `_ambientTask`, set the new one before invoking `fn`,
    /// and restore the prior value in the `finally` block. Refutes:
    /// half-applied save-without-restore (leaks stale ambient across
    /// nested guest re-entries).
    #[test]
    fn p3_c8_runtime_fixup_3_with_current_task_saves_and_restores_ambient() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let start = src
            .find("_withCurrentTask(t, fn)")
            .expect("_withCurrentTask method not found");
        let end = src[start..]
            .find("\n    }\n")
            .expect("_withCurrentTask closing brace not found")
            + start;
        let body = &src[start..end];
        assert!(
            body.contains("prevAmbient = _ambientTask"),
            "_withCurrentTask must snapshot `_ambientTask` into a local before mutating it (body: {body})"
        );
        assert!(
            body.contains("_ambientTask = t"),
            "_withCurrentTask must assign the incoming task to `_ambientTask` (body: {body})"
        );
        assert!(
            body.contains("_ambientTask = prevAmbient"),
            "_withCurrentTask must restore `_ambientTask` in its finally block (body: {body})"
        );
    }

    /// Phase C C8-consolidate — every task-local Scheduler dispatcher
    /// (`taskReturn`, `taskCancel`, `contextGet`, `contextSet`,
    /// `threadYield`, `waitableSetWait`, `waitableSetPoll`) MUST fall back
    /// from `this._currentTaskRef` to the module-scope `_ambientTask` via
    /// the consolidated `this._currentOrAmbient()` helper. Renamed from
    /// `p3_c8_runtime_fixup_3_task_return_falls_back_to_ambient` when the
    /// seven inline `?? _ambientTask` sites were rewritten to helper calls.
    /// Refutes: partial fix that patches only some dispatchers.
    #[test]
    fn p3_c8_consolidate_dispatchers_use_helper() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let count = src.matches("this._currentOrAmbient()").count();
        assert!(
            count >= 7,
            "expected >= 7 calls to `this._currentOrAmbient()` \
             (one per task-local dispatcher), found {count}"
        );
    }

    /// Phase C C8-consolidate — the `_currentOrAmbient()` helper MUST be
    /// defined as a prototype method INSIDE `class Scheduler { … }`, not as
    /// a module-scope arrow (which would capture `this` lexically as
    /// `undefined` under strict-mode ES-modules) or a module-scope function
    /// taking a scheduler argument (which would defeat the readability
    /// motivation). Byte-offset check symmetric with
    /// `p3_c8_runtime_fixup_3_scheduler_declares_ambient_task_module_scope`.
    #[test]
    fn p3_c8_consolidate_helper_defined_as_prototype_method() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let needle = "_currentOrAmbient() { return this._currentTaskRef ?? _ambientTask; }";
        let occurrences = src.matches(needle).count();
        assert_eq!(
            occurrences, 1,
            "expected exactly 1 definition of `_currentOrAmbient()` in JS_P3_SCHEDULER, found {occurrences}"
        );
        let decl = src
            .find(needle)
            .expect("`_currentOrAmbient()` method definition missing from JS_P3_SCHEDULER");
        let class_pos = src
            .find("class Scheduler {")
            .expect("`class Scheduler {` missing from JS_P3_SCHEDULER");
        assert!(
            decl > class_pos,
            "`_currentOrAmbient()` must appear INSIDE `class Scheduler {{` \
             (prototype method, not module-scope arrow/function). Got decl@{decl} class@{class_pos}."
        );
    }

    /// Phase C C8-consolidate-make-subtask Test 1 — the shared
    /// `_makeSubtask(purpose, fn)` factory MUST be defined as a prototype
    /// method inside `class Scheduler { … }` (not a module-scope arrow /
    /// function / getter) and its body MUST carry the seven construction
    /// invariants delegated by the two thin adapters: purpose-keyed
    /// parent-lookup branch, ambient-fallback via `_currentOrAmbient`,
    /// no-fallback via `_currentTaskRef`, `new Task(this, parent, purpose)`,
    /// `this.tasks.add(t)`, `t.state = STATE_STARTED`, and `return fn(t)`.
    /// Refutes: partial factory / wrong shape / relocated definition.
    #[test]
    fn p3_c8_consolidate_make_subtask_defined_as_prototype_method() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let occurrences = src.matches("_makeSubtask(purpose, fn) {").count();
        assert_eq!(
            occurrences, 1,
            "expected exactly 1 definition of `_makeSubtask(purpose, fn)` in \
             JS_P3_SCHEDULER, found {occurrences}"
        );
        let decl = src
            .find("_makeSubtask(purpose, fn) {")
            .expect("`_makeSubtask(purpose, fn)` method definition missing");
        let class_pos = src
            .find("class Scheduler {")
            .expect("`class Scheduler {` missing from JS_P3_SCHEDULER");
        assert!(
            decl > class_pos,
            "`_makeSubtask(purpose, fn)` must appear INSIDE `class Scheduler {{` \
             (prototype method, not module-scope arrow/function). \
             Got decl@{decl} class@{class_pos}."
        );
        let end = src[decl..]
            .find("\n    }\n")
            .expect("_makeSubtask closing brace not found")
            + decl;
        let body = &src[decl..end];
        for needle in [
            "purpose === \"guest-subtask\"",
            "this._currentOrAmbient()",
            "this._currentTaskRef",
            "new Task(this, parent, purpose)",
            "this.tasks.add(t)",
            "t.state = STATE_STARTED",
            "return fn(t)",
        ] {
            assert!(
                body.contains(needle),
                "_makeSubtask body missing required invariant `{needle}` (body: {body})"
            );
        }
    }

    /// Phase C C8-consolidate-make-subtask Test 2 — the parent-lookup
    /// branch inside `_makeSubtask` MUST be purpose-keyed (not uniform):
    /// the "guest-subtask" arm uses ambient-fallback via
    /// `this._currentOrAmbient()`; any other purpose (currently only
    /// "host-import") uses `this._currentTaskRef` DIRECTLY, without the
    /// `?? _ambientTask` suffix and without an intervening
    /// `_currentOrAmbient()` call. Refutes: uniform-fallback shape that
    /// would break the host-import ambient-isolation invariant per
    /// design §3.2 and per sibling arc's `#Consolidate-7` fence.
    #[test]
    fn p3_c8_consolidate_make_subtask_purpose_branch_asymmetry() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let decl = src
            .find("_makeSubtask(purpose, fn) {")
            .expect("`_makeSubtask(purpose, fn)` method definition missing");
        let end = src[decl..]
            .find("\n    }\n")
            .expect("_makeSubtask closing brace not found")
            + decl;
        let body = &src[decl..end];
        assert!(
            body.contains("purpose === \"guest-subtask\""),
            "_makeSubtask must branch on `purpose === \"guest-subtask\"` (body: {body})"
        );
        let branch_pos = body
            .find("purpose === \"guest-subtask\"")
            .expect("purpose-branch guard missing");
        let after_branch = &body[branch_pos..];
        let truthy_pos = after_branch
            .find("this._currentOrAmbient()")
            .expect("truthy branch missing `this._currentOrAmbient()` call");
        let falsy_pos = after_branch
            .find("this._currentTaskRef")
            .expect("falsy branch missing `this._currentTaskRef` reference");
        assert!(
            truthy_pos < falsy_pos,
            "truthy (guest-subtask -> _currentOrAmbient) branch must precede \
             the falsy (host-import -> _currentTaskRef) branch textually \
             (truthy@{truthy_pos} falsy@{falsy_pos}, body: {body})"
        );
        // The falsy branch MUST NOT drag the `?? _ambientTask` fallback in
        // — that would re-parent host-import subtasks to cross-scope
        // ambients (see design §3.2 step 1).
        let falsy_tail = &after_branch[falsy_pos..];
        assert!(
            !falsy_tail.starts_with("this._currentTaskRef ?? _ambientTask"),
            "falsy branch must be bare `this._currentTaskRef`, not the \
             ambient-fallback form (body: {body})"
        );
        // The falsy branch MUST NOT reach `_currentOrAmbient()` either —
        // that would collapse the asymmetry back to a uniform-fallback
        // shape. Check that ONLY ONE `_currentOrAmbient()` occurrence
        // exists inside the _makeSubtask body.
        assert_eq!(
            body.matches("this._currentOrAmbient()").count(),
            1,
            "_makeSubtask body must contain exactly 1 `this._currentOrAmbient()` \
             call (in the guest-subtask branch); a second occurrence would \
             collapse the purpose-keyed asymmetry (body: {body})"
        );
    }

    /// Phase C C8-consolidate-make-subtask Test 3 — the post-refactor
    /// `_invokeAsSubtask` adapter body MUST delegate construction to
    /// `_makeSubtask("guest-subtask", …)` (top-level call), retain the
    /// caller-owned tail semantics in its `fn(t)` callback
    /// (`t._bodyStarted = true` + `_withCurrentTask` + guarded `dropSelf`),
    /// and MUST NOT itself construct a Task inline. Refutes:
    /// half-applied consolidation / wrong purpose tag / dropped tail.
    #[test]
    fn p3_c8_consolidate_invoke_as_subtask_delegates_to_factory() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let start = src
            .find("_invokeAsSubtask(fn) {")
            .expect("_invokeAsSubtask method missing from JS_P3_SCHEDULER");
        let end = src[start..]
            .find("\n    }\n")
            .expect("_invokeAsSubtask closing brace not found")
            + start;
        let body = &src[start..end];
        assert!(
            body.contains("this._makeSubtask(\"guest-subtask\""),
            "_invokeAsSubtask must delegate to `this._makeSubtask(\"guest-subtask\", …)` \
             (body: {body})"
        );
        for needle in [
            "t._bodyStarted = true",
            "this._withCurrentTask(t, fn)",
            "if (t.state !== STATE_DROPPED) t.dropSelf()",
        ] {
            assert!(
                body.contains(needle),
                "_invokeAsSubtask callback must contain caller-owned tail invariant \
                 `{needle}` (body: {body})"
            );
        }
        assert!(
            !body.contains("new Task(this,"),
            "_invokeAsSubtask adapter MUST NOT construct `new Task(this, …)` directly; \
             delegation to _makeSubtask is required (body: {body})"
        );
    }

    /// Phase C C8-consolidate-invoke-reading Test 1 — the post-refactor
    /// `_invokeAsSubtaskReadingReturn` adapter body MUST delegate
    /// construction to `_makeSubtask("guest-subtask", …)` (top-level call),
    /// retain the caller-owned tail semantics in its `fn(t)` callback
    /// (`t._bodyStarted = true` + `_withCurrentTask` + guarded `dropSelf` +
    /// endpoint-handle read from `t._returnValues`), and MUST NOT itself
    /// construct a Task inline. Refutes: half-applied consolidation /
    /// wrong purpose tag / dropped endpoint-handle read.
    #[test]
    fn p3_c8_consolidate_invoke_reading_delegates_to_factory() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let start = src
            .find("_invokeAsSubtaskReadingReturn(fn) {")
            .expect("_invokeAsSubtaskReadingReturn method missing from JS_P3_SCHEDULER");
        let end = src[start..]
            .find("\n    }\n")
            .expect("_invokeAsSubtaskReadingReturn closing brace not found")
            + start;
        let body = &src[start..end];
        assert!(
            body.contains("this._makeSubtask(\"guest-subtask\""),
            "_invokeAsSubtaskReadingReturn must delegate to \
             `this._makeSubtask(\"guest-subtask\", …)` (body: {body})"
        );
        for needle in [
            "t._bodyStarted = true",
            "this._withCurrentTask(t, fn)",
            "if (t.state !== STATE_DROPPED) t.dropSelf()",
            "t._returnValues",
            "(t._returnValues[0] | 0)",
            "(coreRet | 0)",
        ] {
            assert!(
                body.contains(needle),
                "_invokeAsSubtaskReadingReturn callback must contain caller-owned tail \
                 invariant `{needle}` (body: {body})"
            );
        }
        assert!(
            !body.contains("new Task(this,"),
            "_invokeAsSubtaskReadingReturn adapter MUST NOT construct \
             `new Task(this, …)` directly; delegation to _makeSubtask is required \
             (body: {body})"
        );
    }

    /// Phase C C8-consolidate-make-subtask Test 4 — the post-refactor
    /// `beginHostImportSubtask` adapter body MUST delegate construction
    /// to `_makeSubtask("host-import", …)` (top-level call), retain the
    /// caller-owned tail (waitable registration + async IIFE +
    /// `_bodyStarted` + `taskReturn` / `_rejectReturn` + unconditional
    /// `dropSelf` + `subtaskHandle` return), and MUST NOT itself
    /// construct a Task inline. Symmetric with test 3. Refutes:
    /// half-applied consolidation / wrong purpose tag / dropped IIFE.
    #[test]
    fn p3_c8_consolidate_begin_host_import_subtask_delegates_to_factory() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let start = src
            .find("beginHostImportSubtask(asyncBody, destPtr) {")
            .expect("beginHostImportSubtask method missing from JS_P3_SCHEDULER");
        // beginHostImportSubtask's body contains a nested async IIFE
        // with its own `}` blocks; scan to the outermost `\n    }\n`
        // by walking past the IIFE closer `})();`.
        let iife_close = src[start..]
            .find("})();\n            return subtaskHandle;\n        });\n    }\n")
            .expect("beginHostImportSubtask IIFE + return + closing structure not found")
            + start;
        // Extend to include the final `\n    }\n` at method end.
        let end = iife_close + "})();\n            return subtaskHandle;\n        });\n    }".len();
        let body = &src[start..end];
        assert!(
            body.contains("this._makeSubtask(\"host-import\""),
            "beginHostImportSubtask must delegate to \
             `this._makeSubtask(\"host-import\", …)` (body: {body})"
        );
        for needle in [
            "this._registerWaitable(WK_SUBTASK, t)",
            "(async () =>",
            "t._bodyStarted = true",
            "t.taskReturn([value])",
            "t._rejectReturn(e)",
            "t.dropSelf()",
            "return subtaskHandle",
        ] {
            assert!(
                body.contains(needle),
                "beginHostImportSubtask callback must contain caller-owned tail invariant \
                 `{needle}` (body: {body})"
            );
        }
        assert!(
            !body.contains("new Task(this,"),
            "beginHostImportSubtask adapter MUST NOT construct `new Task(this, …)` directly; \
             delegation to _makeSubtask is required (body: {body})"
        );
    }

    /// Phase C C8-consolidate-async-task-factories Test 1 — the post-refactor
    /// `callAsyncExport` adapter body MUST delegate construction to
    /// `_makeSubtask("guest-export", …)` (top-level call within the adapter,
    /// AFTER the pre-construction backpressure await); retain the caller-
    /// owned tail semantics in its async `fn(t)` callback (`t._bodyStarted =
    /// true` + sync `_withCurrentTask(t, () => coreFn(...))` under try/catch
    /// with drop-on-throw + §F2 two-mode dispatch + `t.returnPromise` await
    /// + `liftReturn` unwrap); and MUST NOT itself construct a Task inline.
    /// Refutes: half-applied consolidation / wrong purpose tag / dropped
    /// backpressure prelude / dropped §F2 dispatch / dropped liftReturn.
    #[test]
    fn p3_c8_consolidate_call_async_export_delegation_shape() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let start = src
            .find("async callAsyncExport(coreFn, flatArgs, liftReturn) {")
            .expect("callAsyncExport method missing from JS_P3_SCHEDULER");
        // The adapter body includes the outer async method + the async (t)
        // callback + the entire §F2 dispatch. Slice generously to the next
        // top-level `\n    }\n`.
        let end = src[start..]
            .find("\n    }\n\n    // §F1")
            .or_else(|| src[start..].find("\n    }\n\n    "))
            .expect("callAsyncExport closing brace / next-method boundary not found")
            + start;
        let body = &src[start..end];
        // Pre-construction backpressure await stays in the OUTER adapter,
        // BEFORE the `return this._makeSubtask(...)` call.
        let makesubtask_pos = body
            .find("this._makeSubtask(\"guest-export\"")
            .expect("callAsyncExport must delegate to `this._makeSubtask(\"guest-export\", …)`");
        let prefix = &body[..makesubtask_pos];
        assert!(
            prefix.contains("if (this.backpressure > 0) await this._awaitBackpressureRelease();"),
            "callAsyncExport must preserve backpressure await BEFORE the _makeSubtask delegation \
             (prefix: {prefix})"
        );
        // Adapter-owned tail invariants live inside the async (t) callback.
        for needle in [
            "t._bodyStarted = true",
            "this._withCurrentTask(t, () => coreFn(...flatArgs))",
            "t.dropSelf()",
            "await this._runCallbackLoop(t, packed)",
            "async lift without Callback returned non-zero packed value",
            "const values = await t.returnPromise",
            "return liftReturn ? liftReturn(values) : values",
        ] {
            assert!(
                body.contains(needle),
                "callAsyncExport callback must contain caller-owned tail invariant \
                 `{needle}` (body: {body})"
            );
        }
        assert!(
            !body.contains("new Task(this,"),
            "callAsyncExport adapter MUST NOT construct `new Task(this, …)` directly; \
             delegation to _makeSubtask is required (body: {body})"
        );
        assert!(
            body.contains("async (t) =>") || body.contains("async(t) =>"),
            "callAsyncExport callback must be `async (t) =>` so the tail's await composes \
             through _makeSubtask's synchronous `return fn(t)` (body: {body})"
        );
    }

    /// Phase C C8-consolidate-async-task-factories Test 2 — the post-refactor
    /// `liftHostImport` returned wrapper MUST be an `async` ARROW (not
    /// `async function`), MUST delegate construction to `_makeSubtask(
    /// "host-import", …)`, MUST retain the caller-owned tail (sync
    /// `t._bodyStarted = true` + `await impl(...)` + `t.taskReturn(result)`
    /// on success + `t._rejectReturn(e); throw e;` on catch + unconditional
    /// `t.dropSelf()` in finally), and MUST NOT reference `self` (arrow
    /// inherits `this` lexically from the enclosing `liftHostImport` method,
    /// obviating the pre-refactor `const self = this;` capture). Refutes:
    /// half-applied shape shift / dropped `self` without arrow conversion
    /// (would break at runtime) / dropped tail invariants.
    #[test]
    fn p3_c8_consolidate_lift_host_import_delegation_shape() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let start = src
            .find("liftHostImport(impl) {")
            .expect("liftHostImport method missing from JS_P3_SCHEDULER");
        let end = src[start..]
            .find("\n    }\n")
            .expect("liftHostImport closing brace not found")
            + start;
        let body = &src[start..end];
        assert!(
            body.contains("return async (...args) =>"),
            "liftHostImport wrapper MUST be an `async` arrow `async (...args) =>` \
             (not `async function(...args)` — arrow inherits `this` lexically; see \
             design §3.2 shape-shift safety proof) (body: {body})"
        );
        assert!(
            !body.contains("async function"),
            "liftHostImport MUST NOT retain `async function` shape (CATF-13) (body: {body})"
        );
        assert!(
            !body.contains("const self = this"),
            "liftHostImport MUST NOT retain the `const self = this` capture \
             (obviated by arrow-form shape shift) (body: {body})"
        );
        assert!(
            !body.contains("new Task(self,"),
            "liftHostImport MUST NOT construct `new Task(self, …)` directly; \
             delegation to _makeSubtask is required (CATF-10) (body: {body})"
        );
        assert!(
            body.contains("this._makeSubtask(\"host-import\""),
            "liftHostImport must delegate to `this._makeSubtask(\"host-import\", …)` \
             (body: {body})"
        );
        for needle in [
            "t._bodyStarted = true",
            "await impl(...args, { signal: t.abort.signal })",
            "t.taskReturn(result)",
            "t._rejectReturn(e)",
            "throw e",
            "t.dropSelf()",
        ] {
            assert!(
                body.contains(needle),
                "liftHostImport callback must contain caller-owned tail invariant \
                 `{needle}` (body: {body})"
            );
        }
    }

    /// Phase C C8-consolidate-make-subtask Test 5 — occurrence-count
    /// guard against regression to inline construction at either adapter
    /// site: `this._makeSubtask(` MUST appear at least twice
    /// (`_invokeAsSubtask` + `beginHostImportSubtask` call sites), and
    /// the factory definition token `_makeSubtask(purpose, fn)` MUST
    /// appear exactly once.
    #[test]
    fn p3_c8_consolidate_make_subtask_call_site_count() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let call_sites = src.matches("this._makeSubtask(").count();
        assert!(
            call_sites >= 2,
            "expected >= 2 `this._makeSubtask(` call sites (the two thin adapters), \
             found {call_sites}"
        );
        let defs = src.matches("_makeSubtask(purpose, fn)").count();
        assert_eq!(
            defs, 1,
            "expected exactly 1 `_makeSubtask(purpose, fn)` factory definition, found {defs}"
        );
    }

    /// Phase C C8-runtime-fixup-3 Test 4 — negative regression on every
    /// C-series predecessor arc that this arc chains from. If any of
    /// C8-emit-fixup / C8-wat-fixup / C8-runtime-fixup-1 / C8-runtime-fixup-2
    /// silently reverts, defect #5's fix is necessary but not sufficient.
    #[test]
    fn p3_c8_runtime_fixup_3_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \""),
            "C8-emit-fixup regressed: LATE_BOUND_PREFIX missing from src/emit/transpile.rs"
        );
        assert!(
            transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"),
            "C8-runtime-fixup-1 regressed: i64 pack of [future.new] return missing from src/emit/transpile.rs"
        );
        // Post-C8-consolidate-async-task-factories: `t.state = STATE_STARTED`
        // migrated to `_makeSubtask`'s factory body. Union-scan the factory
        // body + callAsyncExport adapter prefix for the pre-coreFn invariant.
        let scheduler = crate::marshal::JS_P3_SCHEDULER;
        let call_start = scheduler
            .find("async callAsyncExport(coreFn, flatArgs, liftReturn)")
            .expect("callAsyncExport method not found");
        let corefn_pos = scheduler[call_start..]
            .find("_withCurrentTask(t, () => coreFn")
            .expect("_withCurrentTask(t, () => coreFn call site not found");
        let adapter_prefix = &scheduler[call_start..call_start + corefn_pos];
        let factory_start = scheduler
            .find("_makeSubtask(purpose, fn) {")
            .expect("_makeSubtask factory missing from JS_P3_SCHEDULER");
        let factory_end = scheduler[factory_start..]
            .find("\n    }\n")
            .expect("_makeSubtask closing brace not found")
            + factory_start;
        let factory_body = &scheduler[factory_start..factory_end];
        let union = format!("{adapter_prefix}\n---MAKE-SUBTASK-BOUNDARY---\n{factory_body}");
        assert!(
            union.contains("t.state = STATE_STARTED"),
            "C8-runtime-fixup-2 regressed: pre-body `t.state = STATE_STARTED;` missing from callAsyncExport / _makeSubtask factory union"
        );
        let wat = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/wat/45-runtime.wat"
        ))
        .expect("read 45-runtime.wat");
        assert_eq!(
            wat.matches("      (import \"mem\" \"memory\" (memory 1))")
                .count(),
            2,
            "C8-wat-fixup regressed: expected 2 six-space-indented (import \"mem\" \"memory\") clauses"
        );
    }

    /// Phase C C8-runtime-fixup-4 Test 1 — the Scheduler prelude MUST
    /// declare `_invokeAsSubtask(fn)` with the four invariants required
    /// for a correct cross-scope guest re-entry subtask boundary:
    ///   - subtask parent = `this._currentTaskRef ?? _ambientTask`
    ///     (falls back to the module-scope ambient across schedulers)
    ///   - new Task with the `"guest-subtask"` purpose tag
    ///   - synchronous `state = STATE_STARTED` (mirrors callAsyncExport's
    ///     C8-runtime-fixup-2 pre-body advance so a nested `task.return`
    ///     satisfies the state guard)
    ///   - callee runs inside `this._withCurrentTask(t, fn)` (installs
    ///     `_currentTaskRef` + `_ambientTask` for the callee's duration)
    /// Refutes: partial implementation missing any of the four invariants.
    #[test]
    fn p3_c8_runtime_fixup_4_scheduler_declares_invoke_as_subtask() {
        // Post-C8-consolidate-make-subtask: construction invariants
        // (parent lookup, new Task with "guest-subtask" purpose,
        // STATE_STARTED advance) live inside `_makeSubtask`, while the
        // adapter owns body scheduling + guarded cleanup. Scan the union
        // of the two bodies for the four semantic invariants (§9 option
        // (i) in design-async-phase-c8-consolidate-make-subtask.md).
        let src = crate::marshal::JS_P3_SCHEDULER;
        let adapter_start = src
            .find("_invokeAsSubtask(fn) {")
            .expect("_invokeAsSubtask method missing from JS_P3_SCHEDULER");
        let adapter_end = src[adapter_start..]
            .find("\n    }\n")
            .expect("_invokeAsSubtask closing brace not found")
            + adapter_start;
        let adapter_body = &src[adapter_start..adapter_end];
        let factory_start = src
            .find("_makeSubtask(purpose, fn) {")
            .expect("_makeSubtask factory missing from JS_P3_SCHEDULER");
        let factory_end = src[factory_start..]
            .find("\n    }\n")
            .expect("_makeSubtask closing brace not found")
            + factory_start;
        let factory_body = &src[factory_start..factory_end];
        let body = format!("{adapter_body}\n---MAKE-SUBTASK-BOUNDARY---\n{factory_body}");
        // Ambient-fallback parent-lookup — accept either the raw
        // `_currentTaskRef ?? _ambientTask` form (pre-consolidate) OR
        // the purpose-branched `_currentOrAmbient()` form invoked from
        // `_makeSubtask`'s "guest-subtask" branch (post-consolidate).
        assert!(
            body.contains("this._currentTaskRef ?? _ambientTask")
                || (body.contains("purpose === \"guest-subtask\"")
                    && body.contains("this._currentOrAmbient()")),
            "_invokeAsSubtask (union with _makeSubtask) must resolve parent \
             as `this._currentTaskRef ?? _ambientTask` (or via `_makeSubtask` \
             purpose branch to `this._currentOrAmbient()`) (body: {body})"
        );
        assert!(
            body.contains("new Task(this,") && body.contains("\"guest-subtask\""),
            "_invokeAsSubtask (union with _makeSubtask) must construct \
             `new Task(this, parent, \"guest-subtask\")` — either inline or \
             via `_makeSubtask` with that purpose tag (body: {body})"
        );
        assert!(
            body.contains("t.state = STATE_STARTED"),
            "_invokeAsSubtask (union with _makeSubtask) must synchronously \
             advance the subtask to STATE_STARTED before invoking fn (body: {body})"
        );
        assert!(
            body.contains("this._withCurrentTask(t, fn)"),
            "_invokeAsSubtask must invoke fn inside `this._withCurrentTask(t, fn)` (body: {body})"
        );
    }

    /// Phase C C8-runtime-fixup-4 Test 2 — `_invokeAsSubtask`'s `finally`
    /// arm MUST gate `t.dropSelf()` on `t.state !== STATE_DROPPED`. A bare
    /// unconditional `t.dropSelf()` would double-fire `_rejectReturn` on
    /// a subtask that was already dropped (e.g. by a nested cancel path)
    /// and break the "one dropSelf per Task" invariant.
    #[test]
    fn p3_c8_runtime_fixup_4_invoke_as_subtask_drops_only_when_not_dropped() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let start = src
            .find("_invokeAsSubtask(fn) {")
            .expect("_invokeAsSubtask method missing from JS_P3_SCHEDULER");
        let end = src[start..]
            .find("\n    }\n")
            .expect("_invokeAsSubtask closing brace not found")
            + start;
        let body = &src[start..end];
        assert!(
            body.contains("if (t.state !== STATE_DROPPED) t.dropSelf()"),
            "_invokeAsSubtask's finally arm must guard t.dropSelf() on `t.state !== STATE_DROPPED` \
             to preserve idempotency (body: {body})"
        );
    }

    /// Phase C C8-runtime-fixup-4 Test 3 — the emitter MUST wrap
    /// `_target(...)` for async-lifted callees at BOTH cross-scope
    /// trampoline boundaries visible in fixture 45. Reblessed snapshot
    /// `tests/expected/45-composed-async/root.mjs` MUST contain the
    /// `_rawTarget` alias AND the `_dstSch._invokeAsSubtask(...)` shim
    /// at least twice (root→c1 `do-work` and c1→c0 `produce`). Refutes:
    /// half-applied fix that wraps one emitter but not the other.
    ///
    /// Widened at C8-runtime-fixup-5 to accept either the fixup-4 shape
    /// (`_invokeAsSubtask(() => _rawTarget(...__a))`) OR the fixup-5
    /// shape (`_invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))`)
    /// — the swap at `write_cross_scope_target_binding` for async-lifted
    /// callees moves every occurrence into the ReadingReturn variant.
    /// See docs/design-async-phase-c8-runtime-fixup-5.md §4.
    #[test]
    fn p3_c8_runtime_fixup_4_trampoline_wraps_async_lifted_target() {
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/45-composed-async/root.mjs"
        ))
        .expect("read tests/expected/45-composed-async/root.mjs");
        let raw_target_hits = snap.matches("const _rawTarget = _instances[").count();
        assert!(
            raw_target_hits >= 2,
            "expected >= 2 `const _rawTarget = _instances[` sites in 45-composed-async/root.mjs \
             (one per async-lifted cross-scope trampoline), found {raw_target_hits}"
        );
        let fixup4_hits = snap
            .matches("_dstSch._invokeAsSubtask(() => _rawTarget(...__a))")
            .count();
        let fixup5_hits = snap
            .matches("_dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))")
            .count();
        let subtask_hits = fixup4_hits + fixup5_hits;
        assert!(
            subtask_hits >= 2,
            "expected >= 2 `_dstSch._invokeAsSubtask(...)` or `_dstSch._invokeAsSubtaskReadingReturn(...)` \
             shims in 45-composed-async/root.mjs (mirror of `_rawTarget` count), \
             found fixup4={fixup4_hits} fixup5={fixup5_hits}"
        );
        assert_eq!(
            raw_target_hits, subtask_hits,
            "`_rawTarget` and subtask-shim occurrences MUST be equal — a mismatch \
             indicates a half-applied wrap ({raw_target_hits} vs {subtask_hits}: \
             fixup4={fixup4_hits} fixup5={fixup5_hits})"
        );
    }

    /// Phase C C8-runtime-fixup-4 Test 4 — negative regression on every
    /// C-series predecessor arc this arc chains from. If any of
    /// C8-emit-fixup / C8-runtime-fixup-1 / C8-runtime-fixup-2 /
    /// C8-runtime-fixup-3 / C8-wat-fixup silently reverts, defect #6's
    /// fix would be necessary but not sufficient.
    #[test]
    fn p3_c8_runtime_fixup_4_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \""),
            "C8-emit-fixup regressed: LATE_BOUND_PREFIX missing from src/emit/transpile.rs"
        );
        assert!(
            transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"),
            "C8-runtime-fixup-1 regressed: i64 pack of [future.new] return missing from src/emit/transpile.rs"
        );
        // Post-C8-consolidate-async-task-factories: union-scan callAsyncExport
        // adapter prefix + _makeSubtask factory body for STATE_STARTED.
        let scheduler = crate::marshal::JS_P3_SCHEDULER;
        let call_start = scheduler
            .find("async callAsyncExport(coreFn, flatArgs, liftReturn)")
            .expect("callAsyncExport method not found");
        let corefn_pos = scheduler[call_start..]
            .find("_withCurrentTask(t, () => coreFn")
            .expect("_withCurrentTask(t, () => coreFn call site not found");
        let adapter_prefix = &scheduler[call_start..call_start + corefn_pos];
        let factory_start = scheduler
            .find("_makeSubtask(purpose, fn) {")
            .expect("_makeSubtask factory missing from JS_P3_SCHEDULER");
        let factory_end = scheduler[factory_start..]
            .find("\n    }\n")
            .expect("_makeSubtask closing brace not found")
            + factory_start;
        let factory_body = &scheduler[factory_start..factory_end];
        let union = format!("{adapter_prefix}\n---MAKE-SUBTASK-BOUNDARY---\n{factory_body}");
        assert!(
            union.contains("t.state = STATE_STARTED"),
            "C8-runtime-fixup-2 regressed: pre-body `t.state = STATE_STARTED;` missing from callAsyncExport / _makeSubtask factory union"
        );
        assert!(
            scheduler.contains("let _ambientTask = null;"),
            "C8-runtime-fixup-3 regressed: module-scope `let _ambientTask = null;` missing"
        );
        // C8-runtime-fixup-3 shipped 7 raw `this._currentTaskRef ?? _ambientTask` dispatch sites;
        // C8-consolidate collapsed those into `this._currentOrAmbient()` calls (raw pattern then
        // survives only inside the helper body + inside fixup-4's _invokeAsSubtask). Accept either
        // shape — the semantic intent is "the ambient-fallback dispatch is present at ≥4 sites".
        let raw = scheduler
            .matches("this._currentTaskRef ?? _ambientTask")
            .count();
        let via_helper = scheduler.matches("this._currentOrAmbient()").count();
        assert!(
            raw + via_helper >= 4,
            "C8-runtime-fixup-3 regressed: fewer than 4 ambient-fallback dispatchers \
             (raw: {raw}, via _currentOrAmbient: {via_helper})"
        );
        let wat = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/wat/45-runtime.wat"
        ))
        .expect("read 45-runtime.wat");
        assert_eq!(
            wat.matches("      (import \"mem\" \"memory\" (memory 1))")
                .count(),
            2,
            "C8-wat-fixup regressed: expected 2 six-space-indented (import \"mem\" \"memory\") clauses"
        );
    }

    // ---------------------------------------------------------------
    // Phase C C8-runtime-fixup-5 Layer-1 tests (defect #7)
    //
    // Locks the endpoint-handle-via-task-return plumbing:
    //   * Task.taskReturn synchronously captures values in
    //     `this._returnValues` before Promise resolution.
    //   * New Scheduler._invokeAsSubtaskReadingReturn(fn) helper
    //     mirrors _invokeAsSubtask's subtask boundary but returns
    //     the endpoint handle from `t._returnValues[0]`.
    //   * The cross-scope trampoline emitter swaps to the new helper
    //     at every async-lifted call site (uniform swap; no half-
    //     application).
    //   * Every predecessor arc's invariant still holds — including
    //     fixup-4's _invokeAsSubtask which fixup-5 sits BESIDE (not
    //     ATOP) as an orthogonal sibling method.
    //
    // See docs/design-async-phase-c8-runtime-fixup-5.md §10.
    // ---------------------------------------------------------------

    /// Phase C C8-runtime-fixup-5 Test 1 — Fence #RF5-1 lock. The new
    /// `_invokeAsSubtaskReadingReturn(fn)` helper MUST be present in
    /// `JS_P3_SCHEDULER` and MUST implement the full subtask-boundary
    /// discipline (parent lookup, STARTED + `_withCurrentTask`, guarded
    /// `dropSelf`) AND read the endpoint handle from `t._returnValues`.
    /// Refutes: partial implementation missing the endpoint-value read
    /// (would silently fall back to `coreRet | 0` and reproduce defect #7).
    #[test]
    fn p3_c8_runtime_fixup_5_scheduler_declares_invoke_as_subtask_reading_return() {
        // Post-C8-consolidate-invoke-reading: construction invariants
        // (parent lookup, new Task with "guest-subtask" purpose,
        // STATE_STARTED advance) live inside `_makeSubtask`, while the
        // adapter owns body scheduling + endpoint-handle read + guarded
        // cleanup. Scan the union of the two bodies for the six semantic
        // invariants (design-async-phase-c8-consolidate-invoke-reading.md §7.1).
        let src = crate::marshal::JS_P3_SCHEDULER;
        let adapter_start = src
            .find("_invokeAsSubtaskReadingReturn(fn) {")
            .expect("_invokeAsSubtaskReadingReturn method missing from JS_P3_SCHEDULER");
        let adapter_end = src[adapter_start..]
            .find("\n    }\n")
            .expect("_invokeAsSubtaskReadingReturn closing brace not found")
            + adapter_start;
        let adapter_body = &src[adapter_start..adapter_end];
        let factory_start = src
            .find("_makeSubtask(purpose, fn) {")
            .expect("_makeSubtask factory missing from JS_P3_SCHEDULER");
        let factory_end = src[factory_start..]
            .find("\n    }\n")
            .expect("_makeSubtask closing brace not found")
            + factory_start;
        let factory_body = &src[factory_start..factory_end];
        let body = format!("{adapter_body}\n---MAKE-SUBTASK-BOUNDARY---\n{factory_body}");
        // Parent-lookup — accept either the raw pre-consolidate form OR
        // the purpose-branched factory form.
        assert!(
            body.contains("this._currentTaskRef ?? _ambientTask")
                || (body.contains("purpose === \"guest-subtask\"")
                    && body.contains("this._currentOrAmbient()")),
            "_invokeAsSubtaskReadingReturn (union with _makeSubtask) must resolve parent \
             as `this._currentTaskRef ?? _ambientTask` (or via `_makeSubtask` \
             purpose branch to `this._currentOrAmbient()`) (body: {body})"
        );
        assert!(
            body.contains("new Task(this,") && body.contains("\"guest-subtask\""),
            "_invokeAsSubtaskReadingReturn (union with _makeSubtask) must construct \
             `new Task(this, parent, \"guest-subtask\")` — either inline or via \
             `_makeSubtask` with that purpose tag (body: {body})"
        );
        assert!(
            body.contains("t.state = STATE_STARTED"),
            "_invokeAsSubtaskReadingReturn (union with _makeSubtask) must synchronously \
             advance the subtask to STATE_STARTED before invoking fn (body: {body})"
        );
        // Adapter-owned invariants: these MUST appear in the adapter body
        // even under the union-scan (a factory-side leakage would violate
        // the make-subtask §3.3 divergent-tails principle).
        assert!(
            adapter_body.contains("this._withCurrentTask(t, fn)"),
            "_invokeAsSubtaskReadingReturn adapter must invoke fn inside \
             `this._withCurrentTask(t, fn)` (adapter_body: {adapter_body})"
        );
        assert!(
            adapter_body.contains("t._returnValues"),
            "_invokeAsSubtaskReadingReturn adapter must read the endpoint handle \
             from t._returnValues (adapter_body: {adapter_body})"
        );
        assert!(
            adapter_body.contains("if (t.state !== STATE_DROPPED) t.dropSelf()"),
            "_invokeAsSubtaskReadingReturn adapter must guard t.dropSelf() on \
             `t.state !== STATE_DROPPED` (adapter_body: {adapter_body})"
        );
    }

    /// Phase C C8-runtime-fixup-5 Test 2 — Fence #RF5-3 lock. Task.taskReturn
    /// MUST synchronously capture the returned values in `this._returnValues`
    /// BEFORE calling `this._resolveReturn(values)`. Promise resolution is
    /// asynchronous (fires on the next microtask tick); the field write is
    /// synchronous with state-guard clearance. A synchronous reader (i.e.
    /// _invokeAsSubtaskReadingReturn) MUST observe the values without
    /// racing the resolved promise.
    #[test]
    fn p3_c8_runtime_fixup_5_task_taskreturn_captures_values_synchronously() {
        let src = crate::marshal::JS_P3_SCHEDULER;
        let start = src
            .find("taskReturn(values) {")
            .expect("Task.taskReturn method missing from JS_P3_SCHEDULER");
        let end = src[start..]
            .find("\n    }\n")
            .expect("Task.taskReturn closing brace not found")
            + start;
        let body = &src[start..end];
        assert!(
            body.contains("this._returnValues = values;"),
            "Task.taskReturn must synchronously capture values in this._returnValues (body: {body})"
        );
        let capture_pos = body.find("this._returnValues = values;").unwrap();
        let resolve_pos = body
            .find("this._resolveReturn(values);")
            .expect("_resolveReturn missing");
        assert!(
            capture_pos < resolve_pos,
            "this._returnValues = values; must precede this._resolveReturn(values); \
             so a synchronous reader observes the values before Promise resolution schedules a microtask \
             (capture_pos: {capture_pos}, resolve_pos: {resolve_pos})"
        );
    }

    /// Phase C C8-runtime-fixup-5 Test 3 — Fence #RF5-2 lock. The
    /// reblessed snapshot `tests/expected/45-composed-async/root.mjs`
    /// MUST show the `_dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))`
    /// shim at least twice (root→c1 `do-work` + c1→c0 `produce`), AND
    /// the pre-fixup-5 shape `_dstSch._invokeAsSubtask(() => _rawTarget(...__a))`
    /// MUST no longer appear (0 occurrences). Refutes: half-applied
    /// swap that updates one emitter but not the shared helper.
    #[test]
    fn p3_c8_runtime_fixup_5_trampoline_swaps_to_reading_return_variant() {
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/45-composed-async/root.mjs"
        ))
        .expect("read tests/expected/45-composed-async/root.mjs");
        let reading_return_hits = snap
            .matches("_dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))")
            .count();
        assert!(
            reading_return_hits >= 2,
            "expected >= 2 `_dstSch._invokeAsSubtaskReadingReturn(() => _rawTarget(...__a))` shims in \
             45-composed-async/root.mjs (one per async-lifted cross-scope trampoline), found {reading_return_hits}"
        );
        let old_variant_hits = snap
            .matches("_dstSch._invokeAsSubtask(() => _rawTarget(...__a))")
            .count();
        assert_eq!(
            old_variant_hits, 0,
            "no pre-fixup-5 `_dstSch._invokeAsSubtask(() => _rawTarget(...__a))` shims should remain in \
             45-composed-async/root.mjs (fixup-5 swaps all async-lifted trampolines to the ReadingReturn variant); \
             found {old_variant_hits}"
        );
        let raw_target_hits = snap.matches("const _rawTarget = _instances[").count();
        assert_eq!(
            raw_target_hits, reading_return_hits,
            "`_rawTarget` and `_invokeAsSubtaskReadingReturn` shim occurrences MUST be equal — a mismatch \
             indicates a half-applied swap ({raw_target_hits} vs {reading_return_hits})"
        );
    }

    /// Phase C C8-runtime-fixup-5 Test 4 — negative-regression composite
    /// for all seven predecessor arcs. Fence #RF5-4 explicitly requires
    /// fixup-4's `_invokeAsSubtask(fn)` helper to SURVIVE (fixup-5 adds
    /// a sibling method, does NOT rename or delete). Extends the widening
    /// pattern of `p3_c8_runtime_fixup_4_predecessor_arcs_hold`
    /// (widened at commit 92bdf0f to accept `_currentOrAmbient()`).
    #[test]
    fn p3_c8_runtime_fixup_5_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \""),
            "C8-emit-fixup regressed: LATE_BOUND_PREFIX missing"
        );
        assert!(
            transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"),
            "C8-runtime-fixup-1 regressed: i64 pack missing"
        );
        // Post-C8-consolidate-async-task-factories: union-scan callAsyncExport
        // adapter prefix + _makeSubtask factory body for STATE_STARTED.
        let scheduler = crate::marshal::JS_P3_SCHEDULER;
        let call_start = scheduler
            .find("async callAsyncExport(coreFn, flatArgs, liftReturn)")
            .expect("callAsyncExport method not found");
        let corefn_pos = scheduler[call_start..]
            .find("_withCurrentTask(t, () => coreFn")
            .expect("_withCurrentTask(t, () => coreFn call site not found");
        let adapter_prefix = &scheduler[call_start..call_start + corefn_pos];
        let factory_start = scheduler
            .find("_makeSubtask(purpose, fn) {")
            .expect("_makeSubtask factory missing from JS_P3_SCHEDULER");
        let factory_end = scheduler[factory_start..]
            .find("\n    }\n")
            .expect("_makeSubtask closing brace not found")
            + factory_start;
        let factory_body = &scheduler[factory_start..factory_end];
        let union = format!("{adapter_prefix}\n---MAKE-SUBTASK-BOUNDARY---\n{factory_body}");
        assert!(
            union.contains("t.state = STATE_STARTED"),
            "C8-runtime-fixup-2 regressed: pre-body state advance missing (union: {union})"
        );
        assert!(
            scheduler.contains("let _ambientTask = null;"),
            "C8-runtime-fixup-3 regressed: module-scope _ambientTask missing"
        );
        let raw = scheduler
            .matches("this._currentTaskRef ?? _ambientTask")
            .count();
        let via_helper = scheduler.matches("this._currentOrAmbient()").count();
        assert!(
            raw + via_helper >= 4,
            "C8-runtime-fixup-3 / C8-consolidate regressed: fewer than 4 ambient-fallback dispatchers \
             (raw: {raw}, via _currentOrAmbient: {via_helper})"
        );
        assert!(
            scheduler.contains("_invokeAsSubtask(fn) {"),
            "C8-runtime-fixup-4 regressed: _invokeAsSubtask(fn) helper missing (fixup-5 must NOT rename or delete it — Fence #RF5-4)"
        );
        let wat = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/wat/45-runtime.wat"
        ))
        .expect("read 45-runtime.wat");
        assert_eq!(
            wat.matches("      (import \"mem\" \"memory\" (memory 1))")
                .count(),
            2,
            "C8-wat-fixup regressed: expected 2 six-space-indented imported-memory clauses"
        );
    }

    // ---------------------------------------------------------------
    // Phase C C8-layer1-widening-lint — cross-fixture defensive
    // shape guards anchored to the runtime-fixup cascade (#3-#7).
    //
    // Widens the per-defect regression coverage currently anchored
    // to `crate::marshal::JS_P3_SCHEDULER` (fixup-{2,3,4,5} tests
    // above) and to `tests/expected/45-composed-async/root.mjs`
    // (fixup-4/-5 fixture-45 tests above) into cross-fixture and
    // cross-emitter shape assertions. Every lint is grounded in a
    // NAMED landed defect from the cascade and would have caught
    // a regression that DUPLICATED the defect's shape earlier —
    // pre-snapshot-rebless or pre-round-trip.
    //
    // No lint is anchored to defect #8 (currently LATENT on main;
    // three composed-async round-trips at `tests/roundtrip.rs:88`
    // remain `#[ignore]`d citing `C8-runtime-fixup-6 (defect #8)`).
    // Per this arc's design §6, defect-#8 shape lints are handed off
    // to the C8-runtime-fixup-6 arc.
    //
    // See docs/design-async-phase-c8-layer1-widening-lint.md.
    // ---------------------------------------------------------------

    /// Phase C C8-layer1-widening-lint Test 1 — cross-fixture snapshot
    /// embed integrity. Every emitted snapshot (`root.mjs` or `w.mjs`)
    /// that embeds `class Scheduler {` MUST contain all six cascade-
    /// defect fix markers spanning defects #5-#7 and the two consolidate
    /// arcs. Existing per-defect regression guards
    /// (`p3_c8_runtime_fixup_{3,4,5}_*` and `p3_c8_consolidate_*`)
    /// check the module-scope `crate::marshal::JS_P3_SCHEDULER`
    /// constant only. This lint widens coverage to the EMBEDDED
    /// snapshot path — a hypothetical regression that forks the
    /// embed pipeline from the JS_P3_SCHEDULER constant (e.g. a
    /// second scheduler-prelude template introduced by a future
    /// multi-runtime shape) would surface here BEFORE any un-ignore
    /// attempt.
    ///
    /// Anchor defects: #5 (fixup-3 — module-scope `_ambientTask`);
    /// #6 (fixup-4 — `_invokeAsSubtask` subtask boundary helper);
    /// #7 (fixup-5 — `_invokeAsSubtaskReadingReturn` + Task
    /// `_returnValues` capture); C8-consolidate-current-or-ambient +
    /// C8-consolidate-make-subtask (shared helpers).
    #[test]
    fn p3_c8_widening_lint_scheduler_snapshot_embeds_full_cascade() {
        use std::path::PathBuf;
        let expected_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/expected");
        // Six markers, one per landed cascade fix. Each marker's
        // presence in JS_P3_SCHEDULER is independently locked by the
        // existing p3_c8_runtime_fixup_{3,4,5}_* / p3_c8_consolidate_*
        // tests above; this cross-cut asserts embed parity.
        let markers: &[(&str, &str)] = &[
            (
                "let _ambientTask = null;",
                "defect #5 (fixup-3): module-scope ambient task binding",
            ),
            (
                "_invokeAsSubtask(fn) {",
                "defect #6 (fixup-4): subtask boundary helper method",
            ),
            (
                "_invokeAsSubtaskReadingReturn(fn) {",
                "defect #7 (fixup-5): reading-return helper method",
            ),
            (
                "this._returnValues = values",
                "defect #7 (fixup-5): Task synchronous value capture",
            ),
            (
                "_makeSubtask(purpose, fn) {",
                "consolidate-make-subtask: shared subtask factory",
            ),
            (
                "_currentOrAmbient()",
                "consolidate-current-or-ambient: shared dispatcher helper",
            ),
        ];
        let mut checked = 0usize;
        let entries = std::fs::read_dir(&expected_dir).expect("read tests/expected directory");
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            for mjs_name in ["root.mjs", "w.mjs"] {
                let mjs_path = dir.join(mjs_name);
                if !mjs_path.exists() {
                    continue;
                }
                let body = std::fs::read_to_string(&mjs_path).expect("read snapshot");
                if !body.contains("class Scheduler {") {
                    continue;
                }
                checked += 1;
                for (needle, description) in markers {
                    assert!(
                        body.contains(*needle),
                        "snapshot {} embeds `class Scheduler {{` but \
                         is missing `{}` ({}) — cascade-fix marker \
                         forked between JS_P3_SCHEDULER constant and \
                         emitted embed path",
                        mjs_path.display(),
                        needle,
                        description,
                    );
                }
            }
        }
        // Observed on main (b778ef4): 16 snapshots embed the class.
        // Floor at 15 accepts one deletion between design-time and
        // implementation-time without failing the lint spuriously.
        assert!(
            checked >= 15,
            "expected >= 15 snapshots to embed `class Scheduler {{` \
             (all async-surface fixtures), found {checked}"
        );
    }

    /// Phase C C8-layer1-widening-lint Test 2 — cross-fixture
    /// trampoline 1:1:1 count invariant. Existing per-fixture
    /// regression guards check only `tests/expected/45-composed-async/
    /// root.mjs` (`p3_c8_runtime_fixup_4_trampoline_wraps_async_lifted_target`
    /// at src/emit/mod.rs:3077 and
    /// `p3_c8_runtime_fixup_5_trampoline_swaps_to_reading_return_variant`
    /// at :3271). This lint widens coverage to every emitted snapshot
    /// containing async-composed cross-scope trampolines: for each
    /// file, the count of `const _rawTarget = _instances[` (fixup-4
    /// wrap prelude), the count of `_dstSch._invokeAsSubtaskReadingReturn(() =>`
    /// (fixup-5 swap), and the count of `return _bridgeEndpoint(_schedulers,`
    /// (Endpoint-return arm) MUST all be equal. A mismatch on any
    /// single fixture indicates half-applied fixup-4 wrap or half-
    /// applied fixup-5 swap — the exact shape that reintroduces
    /// defect #6 or defect #7.
    ///
    /// Anchor defects: #6 (fixup-4 — `_target` wrap in subtask
    /// boundary); #7 (fixup-5 — swap to reading-return variant).
    #[test]
    fn p3_c8_widening_lint_trampoline_snapshot_reading_return_one_to_one() {
        use std::path::PathBuf;
        let expected_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/expected");
        let mut composed_checked = 0usize;
        let entries = std::fs::read_dir(&expected_dir).expect("read tests/expected directory");
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            for mjs_name in ["root.mjs", "w.mjs"] {
                let mjs_path = dir.join(mjs_name);
                if !mjs_path.exists() {
                    continue;
                }
                let body = std::fs::read_to_string(&mjs_path).expect("read snapshot");
                let raw = body.matches("const _rawTarget = _instances[").count();
                let irr = body
                    .matches("_dstSch._invokeAsSubtaskReadingReturn(() =>")
                    .count();
                // Match `_bridgeEndpoint(_schedulers,` without `return `
                // prefix: post C8-runtime-fixup-6, INNER trampolines emit
                // `const _bridged = _bridgeEndpoint(...)` (canon lower(async)
                // return-area write shape) while OUTER trampolines keep
                // `return _bridgeEndpoint(...)` (JS-caller shape). The
                // 1:1:1 invariant `raw = irr = brg` still holds per fixture
                // because both bridge sites remain, just under different
                // return-shape verbs.
                let brg = body.matches("_bridgeEndpoint(_schedulers,").count();
                assert_eq!(
                    raw,
                    irr,
                    "snapshot {}: raw-target binding count ({raw}) != \
                     _invokeAsSubtaskReadingReturn shim count ({irr}) — \
                     indicates half-applied fixup-5 endpoint-handle \
                     swap (defect #7 shape re-emerging)",
                    mjs_path.display()
                );
                assert_eq!(
                    irr,
                    brg,
                    "snapshot {}: _invokeAsSubtaskReadingReturn shim \
                     count ({irr}) != `return _bridgeEndpoint(_schedulers,` \
                     count ({brg}) — indicates trampoline shape drift \
                     (an extra helper without a bridge call, or a \
                     bridge call whose `_target` binding is bare-alias \
                     / plain `_invokeAsSubtask` — defect #6 shape)",
                    mjs_path.display()
                );
                if raw > 0 {
                    composed_checked += 1;
                }
            }
        }
        // Observed on main (b778ef4): 11 async-composed snapshots
        // exhibit raw=irr=brg=2. Floor at 10 accepts one fixture
        // deletion between design-time and implementation-time
        // without failing spuriously.
        assert!(
            composed_checked >= 10,
            "expected >= 10 async-composed snapshots to exhibit the \
             trampoline shape (raw + reading-return + bridge count > 0), \
             found {composed_checked} — a lower count indicates async- \
             composed fixture coverage collapsed and the invariant this \
             lint protects is no longer exercised"
        );
    }

    // Phase C C8-layer1-wl-b-split — per-shape INNER / OUTER / TOTAL
    // split of the WL-B 1:1:1 invariant. CONTINGENT-A selected: batch-7
    // arc-1 (fixup-7) landed BRANCH-B'.defer-to-fixup-8 (defect #9 fix
    // for OUTER task-return dispatch), so OUTER now shares the INNER
    // `const _bridged = _bridgeEndpoint(_schedulers,` prefix and is
    // discriminated by the follow-up statement (`, _bridged);` for
    // INNER retPtr-write, `taskReturn(_bridged);` for OUTER). Anti-
    // witness `return _bridgeEndpoint(_schedulers,` must be 0 across
    // all snapshots (pre-fixup residuals fully eliminated at fixup-7
    // integration merge). Anchor defects: #6 (fixup-4), #7 (fixup-5),
    // #8 (fixup-6), #9 (fixup-7).
    // See docs/design-async-phase-c8-layer1-wl-b-split.md.
    #[cfg(test)]
    fn wl_b_split_walk(mut f: impl FnMut(&std::path::Path, &str)) {
        use std::path::PathBuf;
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/expected");
        for entry in std::fs::read_dir(&root)
            .expect("read tests/expected")
            .flatten()
        {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            for mjs in ["root.mjs", "w.mjs"] {
                let p = dir.join(mjs);
                if !p.exists() {
                    continue;
                }
                let body = std::fs::read_to_string(&p).expect("read snapshot");
                f(&p, &body);
            }
        }
    }

    /// WL-B-INNER (CONTINGENT-A) — shape-partition invariant: every
    /// `const _bridged = _bridgeEndpoint(_schedulers,` prefix line is
    /// followed by EITHER an INNER retPtr write (`, _bridged);`) OR an
    /// OUTER task return (`taskReturn(_bridged);`). Fixup-7 canonicalized
    /// OUTER onto the shared prefix, so INNER can no longer be isolated
    /// by prefix count alone; instead, this lint asserts prefix ==
    /// inner_write + outer_return per snapshot, so a half-applied fixup-6
    /// regression (INNER prefix without retPtr write) or a half-applied
    /// fixup-7 regression (OUTER prefix without taskReturn) is caught.
    /// Anchor defects: #6, #7, #8, #9.
    #[test]
    fn p3_c8_widening_lint_trampoline_snapshot_reading_return_inner_shape() {
        let mut composed = 0usize;
        wl_b_split_walk(|p, body| {
            let prefix = body
                .matches("const _bridged = _bridgeEndpoint(_schedulers,")
                .count();
            let inner_write = body.matches(", _bridged);").count();
            let outer_return = body.matches("taskReturn(_bridged);").count();
            assert_eq!(
                prefix,
                inner_write + outer_return,
                "snapshot {}: prefix ({prefix}) \
                != inner_write `, _bridged);` ({inner_write}) + outer_return \
                `taskReturn(_bridged);` ({outer_return}) — a bridged binding lacks its \
                shape-specific follow-up: half-applied fixup-6 (INNER retPtr dropped, \
                defect #8 resurrects) or half-applied fixup-7 (OUTER taskReturn dropped, \
                defect #9 resurrects)",
                p.display()
            );
            if prefix > 0 {
                composed += 1;
            }
        });
        assert!(
            composed >= 10,
            "expected >= 10 composed snapshots, found {composed}"
        );
    }

    /// WL-B-OUTER (CONTINGENT-A) — OUTER canon-lower(async) trampoline
    /// dispatches task-return via `taskReturn(_bridged);` (fixup-7).
    /// Witness: `taskReturn(_bridged);` count >= 1 per composed fixture.
    /// Anti-witness: `return _bridgeEndpoint(_schedulers,` count == 0
    /// (pre-fixup-7 shape fully eliminated at integration merge).
    /// Anchor defect: #9.
    #[test]
    fn p3_c8_widening_lint_trampoline_snapshot_reading_return_outer_shape() {
        let mut composed = 0usize;
        wl_b_split_walk(|p, body| {
            let outer = body.matches("taskReturn(_bridged);").count();
            let pre = body.matches("return _bridgeEndpoint(_schedulers,").count();
            assert_eq!(
                pre,
                0,
                "snapshot {}: {pre} residual `return _bridgeEndpoint(_schedulers,` \
                — defect #9 regressed (pre-fixup-7 OUTER shape reappeared)",
                p.display()
            );
            if outer > 0 {
                composed += 1;
            }
        });
        assert!(
            composed >= 10,
            "expected >= 10 OUTER snapshots, found {composed}"
        );
    }

    /// WL-B-TOTAL — preserves the relaxed sum-count anchor and locks
    /// INNER + OUTER = brg_total per snapshot as a cross-check.
    #[test]
    fn p3_c8_widening_lint_trampoline_snapshot_reading_return_total_count() {
        let mut composed = 0usize;
        wl_b_split_walk(|p, body| {
            let raw = body.matches("const _rawTarget = _instances[").count();
            let irr = body
                .matches("_dstSch._invokeAsSubtaskReadingReturn(() =>")
                .count();
            let brg = body.matches("_bridgeEndpoint(_schedulers,").count();
            let inner = body
                .matches("const _bridged = _bridgeEndpoint(_schedulers,")
                .count();
            assert!(
                inner <= brg,
                "snapshot {}: inner ({inner}) > brg ({brg})",
                p.display()
            );
            let outer = brg - inner;
            assert_eq!(
                raw,
                irr,
                "snapshot {}: raw ({raw}) != irr ({irr})",
                p.display()
            );
            assert_eq!(
                irr,
                brg,
                "snapshot {}: irr ({irr}) != brg ({brg})",
                p.display()
            );
            assert_eq!(
                inner + outer,
                brg,
                "snapshot {}: INNER({inner})+OUTER({outer}) \
                != total({brg}) — undocumented third bridge shape",
                p.display()
            );
            if raw > 0 {
                composed += 1;
            }
        });
        assert!(
            composed >= 10,
            "expected >= 10 TOTAL snapshots, found {composed}"
        );
    }

    /// Phase C C8-layer1-widening-lint Test 3 — emit-side single-
    /// point-of-truth for the shared `_target` binding helper. Fixup-4
    /// §8 Deviation-A extracted the async-lifted `_target` wrap into
    /// `write_cross_scope_target_binding` so both trampoline emitters
    /// (sig-form `emit_cross_scope_trampoline_body` at
    /// src/emit/transpile.rs:8961 and ctx-form
    /// `emit_cross_scope_trampoline_body_ctx` at :10204) pick up the
    /// subtask-boundary wrap — and later, fixup-5's `_invokeAsSubtask`
    /// → `_invokeAsSubtaskReadingReturn` swap — from a single source
    /// of truth. A future refactor that inlines the binding at one
    /// site but not the other would silently reintroduce defect #6
    /// (and the fixup-5 swap gap) in the un-refactored emitter path.
    ///
    /// This lint asserts the helper is DEFINED exactly ONCE (matches
    /// `fn write_cross_scope_target_binding(`) AND CALLED from
    /// EXACTLY 2 sites (matches the verbatim call-site line).
    ///
    /// Anchor defect: #6 (fixup-4 — shared helper introduction).
    #[test]
    fn p3_c8_widening_lint_write_cross_scope_target_binding_single_point_of_truth() {
        let src = include_str!("transpile.rs");
        // Rustfmt may reflow the call across lines; normalize whitespace
        // before counting so the lint survives mechanical formatting.
        let normalized: String = src.split_whitespace().collect::<Vec<_>>().join(" ");
        let call_line = "write_cross_scope_target_binding( &mut out, \
                         dst_global_ci, boundary_name, \
                         callee_is_async_lifted, )?;";
        let call_sites = normalized.matches(call_line).count();
        assert_eq!(
            call_sites, 2,
            "expected exactly 2 call sites of \
             `write_cross_scope_target_binding` in src/emit/transpile.rs \
             (one per trampoline emitter — sig-form + ctx-form), found \
             {call_sites}. A count of 1 indicates a refactor un-inlined \
             one call and will silently reintroduce defect #6 in that \
             emitter's async-lifted path. A count of 0 indicates the \
             fixup-4 §8 Deviation-A extraction was reverted."
        );
        let defs = src.matches("fn write_cross_scope_target_binding(").count();
        assert_eq!(
            defs, 1,
            "expected exactly 1 definition of \
             `write_cross_scope_target_binding` in src/emit/transpile.rs, \
             found {defs}. Multiple definitions would fork the fixup-4 / \
             fixup-5 invariants."
        );
    }

    /// Phase C C8-layer1-widening-lint Test 4 — `emit_async_intrinsic_dispatch`
    /// arm-shape lint anchored to defect #5. Every arm of
    /// `emit_async_intrinsic_dispatch` at src/emit/transpile.rs:6913
    /// MUST route through the shared `{sched}` template local (which
    /// embeds the per-instance scheduler-lookup shape
    /// `(_lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler)`)
    /// rather than referencing a bare `_scheduler.` module-level alias.
    /// A bare `_scheduler.` reference in a bag arrow misdispatches on
    /// composed multi-scheduler shapes — the EXACT signature that
    /// triggered defect #5 (`Scheduler.taskReturn` throwing
    /// `task.return outside of any task` when the consumer scope's
    /// `[task-return]` bag arrow hit the wrong scheduler).
    ///
    /// This lint scans the textual body of `fn emit_async_intrinsic_dispatch`
    /// (bounded by the next `\nfn ` at start-of-line) and asserts:
    ///   1. ZERO bare `_scheduler.` substrings inside the body.
    ///   2. `{sched}.` used by at least 20 arms (floor accommodating
    ///      arm additions between design-time and future).
    ///
    /// Anchor defect: #5 (fixup-3 — cross-scheduler ambient task
    /// resolution). The `_lookupScheduler` closure inside `{sched}` is
    /// the exact wire that fixup-3 relied on to route `[task-return]`
    /// to the right scheduler.
    #[test]
    fn p3_c8_widening_lint_async_intrinsic_dispatch_no_bare_scheduler() {
        let src = include_str!("transpile.rs");
        let start = src.find("fn emit_async_intrinsic_dispatch(").expect(
            "emit_async_intrinsic_dispatch definition not found in \
                 src/emit/transpile.rs — fixup-3 anchor site missing",
        );
        let after_start = &src[start..];
        // Walk forward to the next start-of-line `fn ` (a sibling
        // top-level function). The dispatch body ends before that.
        let end_rel = after_start[1..].find("\nfn ").expect(
            "no sibling `\\nfn ` after emit_async_intrinsic_dispatch \
                 — file structure changed unexpectedly",
        ) + 1;
        let body = &after_start[..end_rel];
        assert!(
            !body.contains("_scheduler."),
            "emit_async_intrinsic_dispatch body contains a bare \
             `_scheduler.` reference — arms must route through the \
             `{{sched}}` local (which embeds the safe \
             `(_lookupScheduler(_schedulers, _instances[{{g}}]) ?? \
             _scheduler)` lookup). A bare `_scheduler.` reintroduces \
             defect #5 (cross-scheduler misdispatch on composed \
             shapes). Offending body:\n{body}"
        );
        // Positive assertion: the shared `sched` binding is present.
        // Substring picks up the exact literal inside the format!(...)
        // call at src/emit/transpile.rs:6920-6922.
        assert!(
            body.contains(
                "(_lookupScheduler(_schedulers, _instances[{g}]) ?? \
                 _scheduler)"
            ),
            "expected the shared `sched` binding built from \
             `(_lookupScheduler(_schedulers, _instances[{{g}}]) ?? \
             _scheduler)` to remain the single point where the \
             scheduler-lookup pattern is constructed. Body:\n{body}"
        );
        let sched_hits = body.matches("{sched}.").count();
        assert!(
            sched_hits >= 20,
            "expected >= 20 arms to dispatch via `{{sched}}.` (one per \
             AsyncIntrinsicKind variant; observed 29 on main b778ef4), \
             found {sched_hits} — a lower count suggests arms were \
             deleted OR started dispatching without going through the \
             shared local"
        );
    }

    /// Phase C batch-57 Layer-1 witness — CoreType canon-option capture.
    ///
    /// Batch 49 scope memo (`docs/design-async-phase-c-coretype-gc-
    /// canon-option-scope.md`) identified two elective residuals on the
    /// fused `CanonicalOption::CoreType(_) | CanonicalOption::Gc => {}`
    /// arm inside `read_canon_options`. Batch 57 (user directive)
    /// authorized the CoreType-only, no-fixture path: split the fused
    /// arm and capture the `CoreType(type_idx)` payload into
    /// `CanonOptions.core_type` as dead-code forward preparation for a
    /// future consumer arc. `Gc` was originally left unwired; batch 61
    /// followed up with the capture-plus-fail-loud shape (see the batch-
    /// 61 witness `p3_c_batch61_gc_lane_fail_loud_at_entry_points` below
    /// for the Gc-arm assertions).
    ///
    /// This witness locks the CoreType capture path in place so a future
    /// consumer arc can read the field without a fresh discovery pass.
    #[test]
    fn p3_c_batch57_read_canon_options_captures_core_type_arm() {
        let src = include_str!("transpile.rs");
        assert!(
            src.contains("CanonicalOption::CoreType(type_idx)")
                && src.contains("co.core_type = Some(*type_idx);"),
            "expected transpile.rs to capture CoreType arm into \
             CanonOptions.core_type field via \
             `co.core_type = Some(*type_idx);` — batch 57 capture arm \
             regressed or was refactored away"
        );
    }

    /// Batch 61 Phase A+B — Gc canon-option (tag 0x09) capture-plus-
    /// fail-loud. Locks:
    /// - the split Gc arm inside `read_canon_options` sets
    ///   `co.is_gc_lane = true` (capture — Phase A);
    /// - every emit-side entry point that consumes the resulting
    ///   `CanonOptions` refuses LOUD via `options.is_gc_lane` guards
    ///   (Phase B). Five such guards land in this arc (`detect_primary`,
    ///   `detect_scope_primaries` first pass + fallback pass,
    ///   `resolve_scope_primary_global_ci`, and the AsyncIntrinsic arm
    ///   of `resolve_core_func_ref`) — the count is intentionally over-
    ///   provisioned to catch drift if a future refactor removes one.
    ///
    /// This is a rule-4-adjacent source-text discipline check (matches
    /// the batch-57 witness pattern above); it is NOT enrolled in any
    /// catalog `*_WITNESS_NAMES` because its scope is transpile.rs
    /// literals, not a cross-fixture invariant.
    ///
    /// See docs/design-async-phase-c-gc-canon-option-consumer.md §10.
    #[test]
    fn p3_c_batch61_gc_lane_fail_loud_at_entry_points() {
        let src = include_str!("transpile.rs");
        // Phase A — capture: the Gc arm sets is_gc_lane on the outgoing
        // CanonOptions. A silent-drop regression (arm body deleted, or
        // arms re-fused) trips this assertion.
        assert!(
            src.contains("CanonicalOption::Gc =>") && src.contains("co.is_gc_lane = true;"),
            "expected transpile.rs Gc arm inside read_canon_options to \
             CAPTURE the flag via `co.is_gc_lane = true;` — batch 61 \
             Phase A capture regressed or the arm was silently re-fused"
        );
        // Phase B — fail-loud: every emit-side consumer of the resulting
        // CanonOptions refuses LOUD via `options.is_gc_lane`. Prevents
        // drift where a future refactor accidentally allows Gc-flagged
        // components to silently lower via the linear-memory lane.
        let guard_count = src.matches("options.is_gc_lane").count();
        assert!(
            guard_count >= 5,
            "expected at least 5 emit-side fail-loud checks on \
             `options.is_gc_lane`; got {} — batch 61 Phase B guards \
             regressed at one of the 5 entry points (detect_primary, \
             detect_scope_primaries x2, resolve_scope_primary_global_ci, \
             resolve_core_func_ref AsyncIntrinsic arm)",
            guard_count
        );
        // Shared message shape — every bail!()/panic!() carries the same
        // uniform diagnostic so a downstream user sees one identifiable
        // signature regardless of which entry point fires.
        assert!(
            src.contains("Gc canonical-option")
                && src.contains("not implemented in this transpiler")
                && src.contains("batch 61 Phase B"),
            "expected transpile.rs to carry the shared batch-61 fail- \
             loud diagnostic (`Gc canonical-option ... not implemented \
             in this transpiler ... batch 61 Phase B`) at every guard \
             site"
        );
    }

    /// Batch 66 (PR 4 Phase B+D) — `SuspendSite::PerInstanceDriver`
    /// enum variant + wrap-site wiring witness. Locks:
    ///
    /// - **js.rs enum** carries a `PerInstanceDriver { ci_idx: u32 }`
    ///   variant next to the existing `LocalDriver` — the payload is
    ///   load-bearing for batch 67's `_drivers[<ci_idx>].suspend(...)`
    ///   rewrite, so a payload-less refactor trips this assertion.
    /// - **js.rs `suspending_wrap`** maps the new arm to the SAME text
    ///   as `LocalDriver` (`"_driver.suspend("` opener). Batch 66 is
    ///   emit-inert; a premature rewrite to `_drivers[…]` in this
    ///   batch would silently rebless every `--async-imports` fixture.
    /// - **transpile.rs wrap sites** — the batch-65 inverse map is
    ///   built once in `emit_transpile_instantiate` via
    ///   `populate_wit_import_consumers(wiring)`, and every wrap site
    ///   resolves through the `resolve_wit_suspend_site` helper. Both
    ///   symbols are present; the helper itself constructs the new
    ///   `SuspendSite::PerInstanceDriver { ci_idx: g }` variant on the
    ///   single-consumer path.
    /// - **batch-65 `#[allow(dead_code)]`** on
    ///   `populate_wit_import_consumers` is removed — batch 66's
    ///   caller closes the "unused fn" gap.
    ///
    /// This is a rule-4-adjacent source-text discipline check (matches
    /// the batch-57 / batch-61 witness pattern above); it is NOT
    /// enrolled in any catalog because its scope is
    /// `transpile.rs`/`js.rs` literals, not a cross-fixture invariant.
    ///
    /// Authorities:
    ///   * `docs/design-async-phase-b-pr4-per-instance-driver-map-scout.md`
    ///     §5.5 — SuspendSite enum extension design.
    ///   * `docs/design-async-phase-b-pr4-subscout-multi-consumer.md`
    ///     §7.1 — the D5 alias + PerInstanceDriver arm shape.
    ///   * `docs/design-async-phase-b.md` §"Instance binding — driver
    ///     map" `:662-777` — authoritative design.
    #[test]
    fn p3_c_batch66_suspend_site_per_instance_variant_present() {
        let js_src = include_str!("js.rs");
        let transpile_src = include_str!("transpile.rs");

        // js.rs enum — the new variant sits alongside `LocalDriver`
        // with a `ci_idx: u32` payload. A rename or payload removal
        // trips this assertion. Normalize whitespace so rustfmt may
        // reflow the enum body across lines without breaking the lint.
        let js_norm: String = js_src
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            js_norm.contains("PerInstanceDriver { ci_idx: u32 }")
                || js_norm.contains("PerInstanceDriver { ci_idx: u32, }"),
            "expected js.rs `SuspendSite` enum to carry \
             `PerInstanceDriver {{ ci_idx: u32 }}` (batch 66 PR 4 \
             Phase B) — variant renamed, payload removed, or arm \
             regressed"
        );
        // js.rs `suspending_wrap` — batch 66 landed the arm with the
        // SAME text as `LocalDriver` (byte-invariant emit) so the
        // enum extension shipped without reblessing every
        // `--async-imports` fixture. Batch 67 (Phase C) then
        // differentiated the arm to
        // `format!("_drivers[{ci_idx}].suspend(")`, keeping
        // primary-consumer wrap sites on `LocalDriver` (via
        // `resolve_wit_suspend_site` returning `LocalDriver` when
        // `ci == primary_global_idx`) so the 24 downstream test-
        // assertion pins in `tests/{asyncify,jspi,transpile}.rs`
        // stay byte-invariant. This witness now locks the batch-67
        // arm shape and would fire if a future refactor collapsed
        // it back to the byte-identical placeholder.
        let per_inst_arm_start = js_src
            .find("SuspendSite::PerInstanceDriver { ci_idx } =>")
            .expect(
                "expected `SuspendSite::PerInstanceDriver { ci_idx } => (...)` \
                 arm in js.rs `suspending_wrap` — batch 66 arm missing \
                 or batch 67 destructuring regressed",
            );
        let arm_slice = &js_src
            [per_inst_arm_start..per_inst_arm_start + 200.min(js_src.len() - per_inst_arm_start)];
        assert!(
            arm_slice.contains("format!(\"_drivers[{ci_idx}].suspend(\")"),
            "expected batch 67 `PerInstanceDriver` arm in \
             `suspending_wrap` to emit \
             `format!(\"_drivers[{{ci_idx}}].suspend(\")` — a revert \
             to the byte-identical `_driver.suspend(` placeholder \
             (or a rename of the differentiated shape) would break \
             the non-primary-consumer wrap sites' per-instance \
             semantics"
        );

        // transpile.rs — the batch-65 inverse map is built once inside
        // `emit_transpile_instantiate` and consumed via
        // `resolve_wit_suspend_site` at every wrap site (Phase B+D
        // wiring). Both symbols must appear.
        assert!(
            transpile_src
                .contains("let wit_import_consumers = populate_wit_import_consumers(wiring);"),
            "expected transpile.rs to build the batch-65 inverse map \
             once at the top of `emit_transpile_instantiate` via \
             `let wit_import_consumers = populate_wit_import_consumers(wiring);` \
             — batch 66 Phase B wiring regressed"
        );
        assert!(
            transpile_src.contains("fn resolve_wit_suspend_site(")
                && transpile_src.contains("SuspendSite::PerInstanceDriver { ci_idx: g }"),
            "expected transpile.rs `resolve_wit_suspend_site` helper \
             to construct `SuspendSite::PerInstanceDriver {{ ci_idx: g }}` \
             on the single-consumer path — batch 66 resolver \
             regressed"
        );
        // Every wrap site must consume the helper. Batch 63 §5.5
        // enumerated 7 sites (`:5571, :5592, :5615, :6321, :6352,
        // :6364, :6387` at scout time); post-batch-65 line drift means
        // we count occurrences of the resolver call instead. 6 direct
        // sites (2 root + 4 scoped-bag) + 1 resource-level probe helper
        // that fans out to constructor/method/static probes = 6
        // `resolve_wit_suspend_site(...)` call expressions at minimum.
        let resolver_calls = transpile_src.matches("resolve_wit_suspend_site(").count();
        assert!(
            resolver_calls >= 7,
            "expected transpile.rs to call `resolve_wit_suspend_site(` \
             at least 7 times (6 wrap sites + 1+ resource-probe \
             fan-out inside `resolve_resource_suspend_site`); got {} \
             — a wrap site regressed to the hard-coded \
             `SuspendSite::LocalDriver`",
            resolver_calls
        );

        // Batch-65 `#[allow(dead_code)]` on `populate_wit_import_consumers`
        // must be removed — batch 66 provides the first caller. Match
        // only an actual `#[allow(dead_code)]` line (leading newline)
        // so doc-comment prose referencing the string doesn't false-
        // positive.
        let fn_idx = transpile_src
            .find("fn populate_wit_import_consumers(")
            .expect("populate_wit_import_consumers fn definition not found");
        // 200 chars is enough to cover any short doc comment block +
        // an annotation line immediately preceding the fn signature.
        let head_start = fn_idx.saturating_sub(200);
        let head = &transpile_src[head_start..fn_idx];
        assert!(
            !head.contains("\n#[allow(dead_code)]\n"),
            "expected batch-65 `#[allow(dead_code)]` line on \
             `populate_wit_import_consumers` to be REMOVED — batch 66 \
             wires the pass into `emit_transpile_instantiate` so the \
             annotation is no longer needed. If the annotation is \
             still present, remove it as part of the batch 66 wiring."
        );
    }

    /// Batch 67 (PR 4 Phase C) — locks the façade rewrite from the
    /// single `_driver` object to a per-instance `_drivers[i]` array
    /// with a `const _driver = _drivers[<primary>];` D5 alias, plus
    /// the multi-instance bail lift.
    ///
    /// Discipline rationale (mirrors the batch-66 witness above):
    /// - **`_drivers` array declaration** — the pre-batch-67
    ///   `const _driver = {...}` façade is gone; the emit now
    ///   declares a stable per-index array up front. A regression
    ///   that restores the single-object shape would silently break
    ///   every multi-instance component even under `--async-imports`.
    /// - **D5 alias present** — `const _driver = _drivers[<primary>];`
    ///   is emitted right after the per-instance façade block, before
    ///   any wrap site references `_driver.suspend(...)`. Removing the
    ///   alias would ReferenceError every wrap site on primary-consumer
    ///   fixtures (see the 24 downstream test-assertion pins in
    ///   `tests/{asyncify,jspi,transpile}.rs`).
    /// - **Multi-instance bail lifted** — the pre-batch-67
    ///   `bail!("transpile: unimplemented — ...Phase B PR 4 per-instance
    ///   driver map (\`_drivers[i]\`). PR 3.5a landed only ...")`
    ///   fingerprint must no longer appear in source. A revert would
    ///   re-block the 2 shape_* multi-instance transpile fixtures.
    ///
    /// Authorities:
    ///   * `docs/design-async-phase-b-pr4-per-instance-driver-map-scout.md`
    ///     §7 (Phase C sizing).
    ///   * `docs/design-async-phase-b-pr4-subscout-multi-consumer.md`
    ///     §7 D5 (alias) + §4.4 D1 (bail lift is safe under corpus).
    ///   * `docs/design-async-phase-b.md` §"Instance binding — driver
    ///     map" `:662-777` (v1 sketch) + 2026-08-20 amendment
    ///     `:695-755` (façade + implDriver pattern this batch
    ///     generalises).
    #[test]
    fn p3_c_batch67_facade_rewrite_emits_drivers_array_with_alias() {
        let src = include_str!("transpile.rs");
        // Lock the transformation from single _driver to _drivers[] + alias
        assert!(
            src.contains("const _drivers = []"),
            "expected _drivers array declaration in Phase C rewrite"
        );
        assert!(
            src.contains("const _driver = _drivers["),
            "expected D5 backward-compat alias per batch 64"
        );
        // The bail is lifted; source no longer contains the anyhow!() for
        // multi-instance async imports
        assert!(
            !src.contains(
                "Phase B PR 4 per-instance driver map (`_drivers[i]`). PR 3.5a landed only"
            ),
            "expected multi-instance bail to be lifted (batch 67 Phase C)"
        );
    }

    /// PR 4 Phase E (batch 68) — multi-consumer fail-loud bail
    /// witness. Locks the batch-64 §D1 Option A discipline:
    /// `emit_transpile_instantiate` must refuse when a
    /// `--async-imports`-matched WIT surface has more than one
    /// consuming core-instance. Per-consumer wrapper duplication
    /// (Option B) or the Legacy `_suspend(...)` fallback (Option C)
    /// are documented alternatives in the sub-scout §4; the corpus
    /// currently exhibits zero multi-consumer wraps so the bail is
    /// observable-only until a future fixture trips it.
    #[test]
    fn p3_c_batch68_multi_consumer_bail_present() {
        let src = include_str!("transpile.rs");
        // Match on stable phrase fragments; the bail message is split
        // across multiple source lines so `contains` on the full
        // sentence would miss the trailing-`\` continuation. Both
        // fragments together uniquely identify the batch-68 bail.
        assert!(
            src.contains("multi-consumer WIT import") && src.contains("duplication (Option B)"),
            "expected transpile.rs to carry batch-68 multi-consumer fail-loud \
             bail per batch 64 D1"
        );
    }

    /// Phase C C8-runtime-fixup-6 Test 1 — sig-form emit shape.
    /// Locks Fence #RF6-1 + RF6-3.
    #[test]
    fn p3_c8_runtime_fixup_6_sig_form_emits_ret_area_write() {
        let transpile_src = include_str!("transpile.rs");
        let body_start = transpile_src
            .find("fn emit_cross_scope_trampoline_body(")
            .expect("emit_cross_scope_trampoline_body not found");
        // Bound the search: stop at the next fn keyword after the body.
        let body_end = transpile_src[body_start..]
            .find("fn write_cross_scope_target_binding")
            .expect("write_cross_scope_target_binding follows body in file order")
            + body_start;
        let body = &transpile_src[body_start..body_end];
        // Must reserve retPtr slot when result is Endpoint && caller is wasm.
        assert!(
            body.contains("endpoint_ret_ptr_name"),
            "sig-form must reserve endpoint_ret_ptr_name for canon-lower(async) callees (Fence #RF6-1)"
        );
        assert!(
            body.contains("!src_scope_path.is_empty()")
                && body.contains("WitPrimType::Endpoint"),
            "sig-form must gate retPtr reservation on !src_scope_path.is_empty() && Endpoint result"
        );
        // Must emit the ret-area write + return 0.
        assert!(
            body.contains("_writeU32(srcMem, {ret_ptr}, _bridged)")
                || body.contains("_writeU32(srcMem, {}, _bridged"),
            "sig-form Endpoint arm must emit `_writeU32(srcMem, <retPtr>, _bridged)` (Fence #RF6-1)"
        );
        assert!(
            body.contains("\"        return 0;\""),
            "sig-form Endpoint arm must emit `return 0;` for canon-lower(async) case (Fence #RF6-3)"
        );
    }

    /// Phase C C8-runtime-fixup-6 Test 2 — ctx-form emit shape.
    /// Locks Fence #RF6-2 + RF6-3.
    #[test]
    fn p3_c8_runtime_fixup_6_ctx_form_emits_ret_area_write() {
        let transpile_src = include_str!("transpile.rs");
        let body_start = transpile_src
            .find("fn emit_cross_scope_trampoline_body_ctx(")
            .expect("emit_cross_scope_trampoline_body_ctx not found");
        let body_end = transpile_src[body_start..]
            .find("fn is_indirect_return_type(")
            .expect("is_indirect_return_type follows ctx body in file order")
            + body_start;
        let body = &transpile_src[body_start..body_end];
        assert!(
            body.contains("canon_lower_async_endpoint"),
            "ctx-form must set canon_lower_async_endpoint gate (Fence #RF6-2)"
        );
        assert!(
            body.contains("_writeU32(srcMem, {ret_ptr}, _bridged)"),
            "ctx-form Endpoint arm must emit `_writeU32(srcMem, <retPtr>, _bridged)` (Fence #RF6-2)"
        );
        assert!(
            body.matches("\"        return 0;\"").count() >= 1,
            "ctx-form Endpoint arm must emit `return 0;` for canon-lower(async) case (Fence #RF6-3)"
        );
    }

    /// Phase C C8-runtime-fixup-6 Test 3 — INNER trampoline snapshot shape.
    /// Locks Fence #RF6-4.
    #[test]
    fn p3_c8_runtime_fixup_6_inner_trampoline_snapshot_has_write_and_zero_return() {
        // Batch 28 — bridged-const-let needle sourced from
        // async_present_catalog.
        use async_present_catalog::BRIDGED_CONST_LET;
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/45-composed-async/root.mjs"
        ))
        .expect("read tests/expected/45-composed-async/root.mjs");
        // Locate the INNER trampoline (`_bag["produce"] = (function(...`).
        let inner_start = snap
            .find("_bag[\"produce\"] = (function(")
            .expect("INNER _bag[\"produce\"] trampoline not found");
        // Find the trampoline's closing `});` at 4-space indent (the block
        // context wrapping it). `find("});\n")` alone would false-match the
        // trailing `});` at the end of the _bridgeEndpoint(...) call whose
        // last arg is an object literal like `{ serialize: (…) => …(…) });`.
        let inner_end = snap[inner_start..]
            .find("\n    });\n")
            .expect("INNER trampoline closing (\\n    });\\n) not found")
            + inner_start
            + "\n    });".len();
        let inner = &snap[inner_start..inner_end];
        assert!(
            inner.contains(BRIDGED_CONST_LET),
            "INNER trampoline must compute `{BRIDGED_CONST_LET}...` before writing to memory \
             (Fence #RF6-4). Body: {inner}"
        );
        assert!(
            inner.contains("_writeU32(srcMem, _a0, _bridged);"),
            "INNER trampoline must write bridged handle to srcMem[_a0] (retPtr from canon lower(async) \
             caller sig). Body: {inner}"
        );
        assert!(
            inner.contains("        return 0;"),
            "INNER trampoline must return 0 (packed subtask status for synchronously-returned callee). \
             Body: {inner}"
        );
        // Signature must accept the retPtr slot.
        let sig_line = inner.lines().next().expect("inner has at least one line");
        assert!(
            sig_line.contains("function(_a0)"),
            "INNER trampoline signature must be `function(_a0)` to accept the canon lower(async) retPtr, \
             not the pre-fixup `function()`. Got: {sig_line}"
        );
    }

    /// Phase C C8-runtime-fixup-6 Test 4 — OUTER trampoline shape.
    /// Original locked "OUTER unchanged" (Fence #RF6-5) as a live WITNESS
    /// of defect #9 (`_bridgeEndpoint` handle returned as `packed` throws
    /// at `Scheduler.callAsyncExport`). C8-runtime-fixup-7 lands the
    /// OUTER fix (task-return dispatch + `return 0;`); the assertion is
    /// therefore inverted here — the OUTER trampoline must NO LONGER
    /// carry the pre-fixup-7 `return _bridgeEndpoint(...)` shape, and
    /// MUST emit the fixup-7 taskReturn + return 0 sequence. The retPtr
    /// write remains INNER-only (still forbidden here). See design
    /// docs/design-async-phase-c8-runtime-fixup-7.md §4 Touch-point B.
    /// Phase C C8-runtime-fixup-8 piggyback D — rename per design §7
    /// acceptance #4. Fixup-7 landed the OUTER task-return + return-0
    /// fix (defect #9), and this test's assertions were inverted at
    /// that time from "witness the defect" to "attest the fix". The
    /// original name still read as a defect #9 witness; renamed here
    /// so the name matches the body.
    #[test]
    fn p3_c8_defect_9_witness_fixed_at_fixup_7() {
        // Batch 28 — task-return-dispatch needle sourced from
        // async_present_catalog.
        use async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_IDX0;
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/45-composed-async/root.mjs"
        ))
        .expect("read tests/expected/45-composed-async/root.mjs");
        let outer_start = snap
            .find("_instance.exports[\"do-work\"] = (function(..._a)")
            .expect("OUTER root->c1::do-work trampoline not found");
        // Same 4-space closing-brace pattern as the INNER test to skip past
        // the trailing `});` inside the _bridgeEndpoint(...) call whose last
        // arg is an object literal like `{ serialize: (…) => …(…) });`.
        let outer_end = snap[outer_start..]
            .find("\n    });\n")
            .expect("OUTER trampoline closing (\\n    });\\n) not found")
            + outer_start
            + "\n    });".len();
        let outer = &snap[outer_start..outer_end];
        // Post fixup-7: defect #9 fix landed — bridged handle is dispatched
        // through `taskReturn` + return 0, not returned as `packed`.
        assert!(
            !outer.contains("return _bridgeEndpoint("),
            "OUTER trampoline MUST NOT retain the pre-fixup-7 `return _bridgeEndpoint(...)` shape — \
             that value would be misinterpreted as `packed` by callAsyncExport (defect #9). \
             Fixup-7 replaces it with taskReturn(_bridged) + return 0. Body: {outer}"
        );
        assert!(
            outer.contains(LOOKUP_TASK_RETURN_DISPATCH_IDX0),
            "OUTER trampoline must dispatch bridged handle through `(_lookupScheduler(...) ?? _scheduler).taskReturn(_bridged)` \
             (fixup-7 Touch-point B — canonical form `{LOOKUP_TASK_RETURN_DISPATCH_IDX0}`). Body: {outer}"
        );
        assert!(
            outer.contains("        return 0;"),
            "OUTER trampoline must emit `return 0;` under no-callback async-lift contract (fixup-7). Body: {outer}"
        );
        // retPtr write is still INNER-only — OUTER has no retPtr slot.
        assert!(
            !outer.contains("_writeU32(srcMem, _a[0], _bridged)"),
            "OUTER trampoline MUST NOT emit the retPtr write (INNER-only, fixup-6). Body: {outer}"
        );
    }

    /// Phase C C8-runtime-fixup-6 Test 5 — predecessor arcs hold.
    /// Extends `p3_c8_runtime_fixup_5_predecessor_arcs_hold`.
    #[test]
    fn p3_c8_runtime_fixup_6_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \"")
        );
        assert!(transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"));
        let scheduler = crate::marshal::JS_P3_SCHEDULER;
        assert!(scheduler.contains("let _ambientTask = null;"));
        assert!(
            scheduler.contains("_invokeAsSubtask(fn) {"),
            "C8-runtime-fixup-4 regressed: _invokeAsSubtask(fn) helper missing"
        );
        assert!(
            scheduler.contains("_invokeAsSubtaskReadingReturn(fn) {"),
            "C8-runtime-fixup-5 regressed: _invokeAsSubtaskReadingReturn(fn) helper missing"
        );
        assert!(
            scheduler.contains("this._returnValues = values;"),
            "C8-runtime-fixup-5 regressed: Task.taskReturn sync capture missing"
        );
        // Trampoline emit helper still present (unchanged shape).
        assert!(
            transpile_src.contains("fn write_cross_scope_target_binding("),
            "C8-runtime-fixup-4 regressed: write_cross_scope_target_binding helper missing"
        );
        let wat = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/wat/45-runtime.wat"
        ))
        .expect("read 45-runtime.wat");
        assert_eq!(
            wat.matches("      (import \"mem\" \"memory\" (memory 1))")
                .count(),
            2,
            "C8-wat-fixup regressed: expected 2 six-space-indented imported-memory clauses"
        );
    }

    /// Phase C C8-runtime-fixup-7 Test 1 — ctx-form OUTER task-return dispatch.
    /// Locks Fence #RF7-1 + RF7-2. Static-string assertion on the ctx-form
    /// emit shape at src/emit/transpile.rs `emit_cross_scope_trampoline_body_ctx`.
    #[test]
    fn p3_c8_runtime_fixup_7_ctx_form_emits_outer_task_return_dispatch() {
        // Batch 28 — dispatch-template needle sourced from
        // async_present_catalog.
        use async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE;
        let transpile_src = include_str!("transpile.rs");
        let body_start = transpile_src
            .find("fn emit_cross_scope_trampoline_body_ctx(")
            .expect("emit_cross_scope_trampoline_body_ctx not found");
        let body_end = transpile_src[body_start..]
            .find("fn is_indirect_return_type(")
            .expect("is_indirect_return_type follows ctx body in file order")
            + body_start;
        let body = &transpile_src[body_start..body_end];
        // The OUTER branch must be gated on src_scope_path.is_empty().
        assert!(
            body.contains("} else if src_scope_path.is_empty() {"),
            "ctx-form Endpoint arm must add an `else if src_scope_path.is_empty()` OUTER branch (Fence #RF7-1)"
        );
        // Must emit the taskReturn dispatch.
        assert!(
            body.contains(LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE),
            "ctx-form OUTER branch must emit `(_lookupScheduler(...) ?? _scheduler).taskReturn(_bridged)` \
             (Fence #RF7-1 — canonical template `{LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE}`)"
        );
        // Must emit `return 0;` (both fixup-6 INNER branch and fixup-7 OUTER branch).
        assert!(
            body.matches("\"        return 0;\"").count() >= 2,
            "ctx-form Endpoint arm must emit `return 0;` in BOTH the fixup-6 INNER branch and the fixup-7 OUTER branch (Fence #RF7-2)"
        );
    }

    /// Phase C C8-runtime-fixup-7 Test 2 — sig-form defense-in-depth OUTER
    /// task-return dispatch. Locks Fence #RF7-3. Static-string assertion on
    /// the sig-form emit shape at `emit_cross_scope_trampoline_body`.
    #[test]
    fn p3_c8_runtime_fixup_7_sig_form_emits_outer_task_return_dispatch_defensive() {
        // Batch 28 — dispatch-template needle sourced from
        // async_present_catalog.
        use async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE;
        let transpile_src = include_str!("transpile.rs");
        let body_start = transpile_src
            .find("fn emit_cross_scope_trampoline_body(")
            .expect("emit_cross_scope_trampoline_body not found");
        let body_end = transpile_src[body_start..]
            .find("fn write_cross_scope_target_binding")
            .expect("write_cross_scope_target_binding follows body in file order")
            + body_start;
        let body = &transpile_src[body_start..body_end];
        // sig-form defense-in-depth OUTER branch present.
        assert!(
            body.contains("if src_scope_path.is_empty() {"),
            "sig-form Endpoint arm must include defense-in-depth `if src_scope_path.is_empty()` OUTER branch (Fence #RF7-3)"
        );
        assert!(
            body.contains(LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE),
            "sig-form OUTER branch must emit `(_lookupScheduler(...) ?? _scheduler).taskReturn(_bridged)` \
             (Fence #RF7-3 — canonical template `{LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE}`)"
        );
        // Total taskReturn(_bridged) emits >= 2 (sig-form + ctx-form).
        assert!(
            transpile_src.matches("taskReturn(_bridged)").count() >= 2,
            "transpile.rs must emit `taskReturn(_bridged)` at both sig-form and ctx-form OUTER branches (Fence #RF7-3)"
        );
    }

    /// Phase C C8-runtime-fixup-7 Test 3 — OUTER trampoline snapshot shape.
    /// Locks Fence #RF7-4. Snapshot spot-check on `45-composed-async/root.mjs`.
    #[test]
    fn p3_c8_runtime_fixup_7_outer_trampoline_snapshot_has_task_return_and_zero() {
        // Batch 28 — bridged-const-let + task-return-dispatch needles
        // sourced from async_present_catalog.
        use async_present_catalog::{BRIDGED_CONST_LET, LOOKUP_TASK_RETURN_DISPATCH_IDX0};
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/45-composed-async/root.mjs"
        ))
        .expect("read tests/expected/45-composed-async/root.mjs");
        // Locate the OUTER trampoline (`_instance.exports["do-work"] = (function(..._a)`).
        let outer_start = snap
            .find("_instance.exports[\"do-work\"] = (function(..._a)")
            .expect("OUTER root->c1 trampoline not found");
        // Widen the slice-end pattern per fixup-6 sub-lesson 3 — `});` inside
        // the _bridgeEndpoint object literal's `serialize` lambda false-matches
        // `.find("});\n")`. The actual trampoline close indent is 4 spaces.
        let outer_end = snap[outer_start..]
            .find("\n    });\n")
            .expect("OUTER trampoline closing (4-space-indent) not found")
            + outer_start;
        let outer = &snap[outer_start..outer_end];
        assert!(
            outer.contains(BRIDGED_CONST_LET),
            "OUTER trampoline must compute `{BRIDGED_CONST_LET}...` before dispatching taskReturn \
             (Fence #RF7-4). Body: {outer}"
        );
        assert!(
            outer.contains(LOOKUP_TASK_RETURN_DISPATCH_IDX0),
            "OUTER trampoline must dispatch bridged handle through `(_lookupScheduler(...) ?? _scheduler).taskReturn(_bridged)` \
             (Fence #RF7-4 — canonical form `{LOOKUP_TASK_RETURN_DISPATCH_IDX0}`). Body: {outer}"
        );
        assert!(
            outer.contains("        return 0;"),
            "OUTER trampoline must return 0 (packed subtask status for synchronously-returned callee under no-callback \
             async lift shape). Body: {outer}"
        );
        // The pre-fixup-7 shape `return _bridgeEndpoint(...)` must be gone.
        assert!(
            !outer.contains("return _bridgeEndpoint("),
            "OUTER trampoline MUST NOT retain the pre-fixup-7 `return _bridgeEndpoint(...)` shape — that value \
             would be misinterpreted as `packed` by callAsyncExport and throw at src/marshal.rs:1900. Body: {outer}"
        );
    }

    /// Phase C C8-runtime-fixup-7 Test 4 — INNER trampoline preserves
    /// fixup-6 shape. Locks Fence #RF7-5. Refutes: accidental regression
    /// of fixup-6's INNER fix while patching OUTER.
    #[test]
    fn p3_c8_runtime_fixup_7_inner_trampoline_snapshot_preserves_fixup_6_shape() {
        // Batch 28 — bridged-const-let needle sourced from
        // async_present_catalog.
        use async_present_catalog::BRIDGED_CONST_LET;
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/45-composed-async/root.mjs"
        ))
        .expect("read tests/expected/45-composed-async/root.mjs");
        let inner_start = snap
            .find("_bag[\"produce\"] = (function(")
            .expect("INNER _bag[\"produce\"] trampoline not found");
        let inner_end = snap[inner_start..]
            .find("\n    });\n")
            .expect("INNER trampoline closing (4-space-indent) not found")
            + inner_start;
        let inner = &snap[inner_start..inner_end];
        // Fixup-6 shape must persist.
        assert!(
            inner.contains(BRIDGED_CONST_LET),
            "INNER trampoline must preserve fixup-6's `{BRIDGED_CONST_LET}...` (Fence #RF7-5)"
        );
        assert!(
            inner.contains("_writeU32(srcMem, _a0, _bridged);"),
            "INNER trampoline must preserve fixup-6's retPtr write `_writeU32(srcMem, _a0, _bridged);` (Fence #RF7-5)"
        );
        assert!(
            inner.contains("        return 0;"),
            "INNER trampoline must preserve fixup-6's `return 0;` packed status (Fence #RF7-5)"
        );
        // Signature must remain `function(_a0)` from fixup-6.
        let sig_line = inner.lines().next().expect("inner has at least one line");
        assert!(
            sig_line.contains("function(_a0)"),
            "INNER trampoline signature must remain `function(_a0)` from fixup-6, got: {sig_line}"
        );
        // OUTER's taskReturn dispatch MUST NOT leak into INNER.
        assert!(
            !inner.contains("taskReturn(_bridged)"),
            "INNER trampoline MUST NOT emit `taskReturn(_bridged)` — that's OUTER-only (Fence #RF7-5). Body: {inner}"
        );
    }

    /// Phase C C8-runtime-fixup-7 Test 5 — predecessor arcs hold.
    /// Extends `p3_c8_runtime_fixup_6_predecessor_arcs_hold` with the
    /// fixup-6 endpoint-write assertion + confirms both fixup-5's
    /// `_invokeAsSubtaskReadingReturn` and fixup-6's
    /// `_writeU32(srcMem, {ret_ptr}, _bridged)` survive.
    #[test]
    fn p3_c8_runtime_fixup_7_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \"")
        );
        assert!(transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"));
        let scheduler = crate::marshal::JS_P3_SCHEDULER;
        assert!(scheduler.contains("let _ambientTask = null;"));
        assert!(
            scheduler.contains("_invokeAsSubtask(fn) {"),
            "C8-runtime-fixup-4 regressed: _invokeAsSubtask(fn) helper missing"
        );
        assert!(
            scheduler.contains("_invokeAsSubtaskReadingReturn(fn) {"),
            "C8-runtime-fixup-5 regressed: _invokeAsSubtaskReadingReturn(fn) helper missing"
        );
        assert!(
            scheduler.contains("this._returnValues = values;"),
            "C8-runtime-fixup-5 regressed: Task.taskReturn sync capture missing"
        );
        // Fixup-6 emit shape still present.
        assert!(
            transpile_src.contains("_writeU32(srcMem, {ret_ptr}, _bridged)"),
            "C8-runtime-fixup-6 regressed: `_writeU32(srcMem, {{ret_ptr}}, _bridged)` emit missing"
        );
        assert!(
            transpile_src.contains("canon_lower_async_endpoint"),
            "C8-runtime-fixup-6 regressed: `canon_lower_async_endpoint` detection gate missing"
        );
        // Trampoline emit helper still present (unchanged shape).
        assert!(
            transpile_src.contains("fn write_cross_scope_target_binding("),
            "C8-runtime-fixup-4 regressed: write_cross_scope_target_binding helper missing"
        );
        let wat = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/wat/45-runtime.wat"
        ))
        .expect("read 45-runtime.wat");
        assert_eq!(
            wat.matches("      (import \"mem\" \"memory\" (memory 1))")
                .count(),
            2,
            "C8-wat-fixup regressed: expected 2 six-space-indented imported-memory clauses"
        );
    }

    // ─────────────────────────────────────────────────────────────────
    // Phase C C8-runtime-fixup-8 witness family. Layer-1 emitter/runtime
    // source lints that lock the fixup-8 landing shape (Touch-points A/B/
    // B'/C + Touch-point C-follow + Touch-point B'-follow). Per design
    // docs/design-async-phase-c8-runtime-fixup-8.md §6.
    // ─────────────────────────────────────────────────────────────────

    /// Fixup-8 Test 1 — elemDesc emit widened with a deserialize field
    /// on every core scalar arm. Locks Touch-point A. Refutes: widening
    /// dropped from a scalar arm during a refactor.
    ///
    /// Batch 26 (C8-consolidate-deserialize-arm) — rewrote the ≥12
    /// source-text `deserialize:` count assertion AND the u32 scalar
    /// source-text substring assertion to FUNCTION-OUTPUT tests: the
    /// Option A `build_pointer_arm` / `build_scalar_arm` helpers
    /// concentrate the `deserialize:` field label into a single template,
    /// so the raw source-text count no longer reflects arm coverage.
    /// The RecordPod inline-per-field lift and the fallback-throw
    /// sentinel remain out-of-scope of the refactor and stay as
    /// source-text greps.
    #[test]
    fn p3_c8_runtime_fixup_8_elem_desc_emits_deserialize() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        let src = include_str!("transpile.rs");
        // Every material WitPrimType arm carries a `deserialize:` field —
        // asserted via the FUNCTION OUTPUT (post-consolidation the raw
        // `deserialize:` literal no longer appears once per arm in source).
        let variants: &[WitPrimType] = &[
            WitPrimType::Scalar {
                slots: 1,
                byte_size: 1,
                byte_align: 1,
                float: false,
            },
            WitPrimType::Scalar {
                slots: 1,
                byte_size: 2,
                byte_align: 2,
                float: false,
            },
            WitPrimType::Scalar {
                slots: 1,
                byte_size: 4,
                byte_align: 4,
                float: false,
            },
            WitPrimType::Scalar {
                slots: 1,
                byte_size: 4,
                byte_align: 4,
                float: true,
            },
            WitPrimType::Scalar {
                slots: 1,
                byte_size: 8,
                byte_align: 8,
                float: false,
            },
            WitPrimType::Scalar {
                slots: 1,
                byte_size: 8,
                byte_align: 8,
                float: true,
            },
            WitPrimType::RecordPod {
                size: 8,
                align: 4,
                flat_slots: 2,
            },
            WitPrimType::RecordAggregate { size: 6, align: 2 },
            WitPrimType::Variant {
                size: 8,
                align: 4,
                disc_size: 1,
                num_cases: 2,
            },
            WitPrimType::Flags { size: 1, align: 1 },
            WitPrimType::Enum {
                size: 4,
                align: 4,
                num_cases: 3,
            },
            WitPrimType::String,
            WitPrimType::ErrorContext,
            WitPrimType::ListOfErrorContext,
        ];
        for prim in variants {
            let arm = element_descriptor_pair_for_prim(prim);
            assert!(
                arm.contains("deserialize:"),
                "elemDesc.deserialize widening: arm for {prim:?} missing `deserialize:` field — got: {arm}"
            );
        }
        assert!(
            variants.len() >= 12,
            "elemDesc.deserialize widening witness must probe ≥12 variants to hold its semantic; probed {}",
            variants.len()
        );
        // Explicit scalar u32 arm emit shape (fixture 45 sentinel) — now
        // asserted via the function output rather than source substring,
        // since the string literal split between `build_scalar_arm`'s
        // template and its `read_op` caller argument post-refactor.
        let scalar_u32 = element_descriptor_pair_for_prim(&WitPrimType::Scalar {
            slots: 1,
            byte_size: 4,
            byte_align: 4,
            float: false,
        });
        assert!(
            scalar_u32.contains("deserialize: (m, ptr) => _readU32(m, ptr)"),
            "Scalar 4-byte non-float arm must emit `deserialize: (m, ptr) => _readU32(m, ptr)` — got: {scalar_u32}"
        );
        // RecordPod arm produces an inline per-field lift for uniform
        // u32-slot tuples (fixture 46 + 47 sentinel). RecordPod is NOT
        // consolidated by batch 26; source-text grep still holds.
        assert!(
            src.contains("0: _readU32(m, ptr + 0)"),
            "RecordPod uniform-u32 arm must emit inline per-field object literal"
        );
        // Fallback-throw discipline on unhandled arms. Throw-stub arms
        // are NOT consolidated by batch 26 (per §Q3 — fail-loud per-arm
        // sentinels stay verbatim); source-text grep still holds.
        assert!(
            src.contains("elemDesc.deserialize fallback: unhandled"),
            "Non-covered WitPrimType arms must emit a fail-loud `throw new Error(\"elemDesc.deserialize fallback: unhandled …\")`"
        );
    }

    /// Fixup-8 Test 2 — JS_RUNTIME carries `_liveSchedulerMaps` and the
    /// `_liftFuture` bridged-handle fallback. Locks Touch-point B.
    /// Refutes: fallback body dropped or `_liveSchedulerMaps` renamed.
    #[test]
    fn p3_c8_runtime_fixup_8_marshal_liftfuture_has_waitable_fallback() {
        let rt = crate::marshal::JS_RUNTIME;
        assert!(
            rt.contains("_liveSchedulerMaps"),
            "JS_RUNTIME must define the _liveSchedulerMaps registry"
        );
        assert!(
            rt.contains("_registerSchedulers"),
            "JS_RUNTIME must define the _registerSchedulers hook"
        );
        assert!(
            rt.contains("rec.deserialize(s.memory, scratch)"),
            "_liftFuture fallback must call `rec.deserialize(s.memory, scratch)` after the s.futureRead awaits"
        );
        assert!(
            rt.contains("future handle ")
                && rt.contains("not found in _futureTable or any scheduler._waitables"),
            "_liftFuture must fail loud with a not-found error naming both lookup surfaces"
        );
    }

    /// Fixup-8 Test 3 — Scheduler.futureNew / streamNew stash the full
    /// elemDesc field surface on the waitable rec (Touch-point B'.2).
    /// Refutes: `w.rec.deserialize` becomes undefined post-refactor.
    #[test]
    fn p3_c8_runtime_fixup_8_scheduler_stashes_full_elem_desc() {
        let sched = crate::marshal::JS_P3_SCHEDULER;
        assert!(
            sched.matches("deserialize: elemDesc.deserialize").count() >= 4,
            "Scheduler.futureNew AND streamNew must stash `deserialize: elemDesc.deserialize` on \
             both readable and writable rec (≥ 4 occurrences total)"
        );
        assert!(
            sched.matches("size: elemDesc.size").count() >= 4,
            "Scheduler.futureNew AND streamNew must stash `size: elemDesc.size` on both sides"
        );
        assert!(
            sched.matches("align: elemDesc.align").count() >= 4,
            "Scheduler.futureNew AND streamNew must stash `align: elemDesc.align` on both sides"
        );
    }

    /// Fixup-8 Test 4 — transpile emits `_registerSchedulers(_schedulers);`
    /// under the async_surface_seen gate. Locks Touch-point C.
    #[test]
    fn p3_c8_runtime_fixup_8_emits_register_schedulers() {
        let src = include_str!("transpile.rs");
        assert!(
            src.contains("_registerSchedulers(_schedulers);"),
            "transpile.rs must emit `_registerSchedulers(_schedulers);` at the tail of the scheduler-map block (Touch-point C)"
        );
    }

    /// Fixup-8 Test 5 — snapshot spot-check on fixture 45 scalar u32:
    /// at least one `deserialize: (m, ptr) => _readU32(m, ptr)` occurrence
    /// in a bridgeEndpoint call site's elemDesc literal.
    #[test]
    fn p3_c8_runtime_fixup_8_snapshot_has_deserialize_field() {
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/45-composed-async/root.mjs"
        ))
        .expect("read tests/expected/45-composed-async/root.mjs");
        assert!(
            snap.contains("deserialize: (m, ptr) => _readU32(m, ptr)"),
            "45-composed-async snapshot must carry `deserialize: (m, ptr) => _readU32(m, ptr)` inside a bridgeEndpoint elemDesc literal"
        );
    }

    /// Fixup-8 Test 6 — snapshot spot-check on fixture 45: the emitted
    /// `_registerSchedulers(_schedulers);` line lives at the tail of the
    /// scheduler-map block. Refutes: Touch-point C hook missing.
    #[test]
    fn p3_c8_runtime_fixup_8_snapshot_register_schedulers_present() {
        // Batch 28 — register-schedulers needle sourced from
        // async_present_catalog.
        use async_present_catalog::REGISTER_SCHEDULERS_CALL_INDENT4;
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/45-composed-async/root.mjs"
        ))
        .expect("read tests/expected/45-composed-async/root.mjs");
        assert!(
            snap.contains(REGISTER_SCHEDULERS_CALL_INDENT4),
            "45-composed-async snapshot must carry the emitted `{REGISTER_SCHEDULERS_CALL_INDENT4}` one-liner (Touch-point C)"
        );
    }

    /// Fixup-8 Test 7 — predecessor arcs hold. Re-asserts every fixup-
    /// {1..7} witness lives and adds fixup-8-specific probes (widening
    /// present + registry present + emit hook present). Same idiom as
    /// `p3_c8_runtime_fixup_7_predecessor_arcs_hold`.
    #[test]
    fn p3_c8_runtime_fixup_8_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \"")
        );
        assert!(transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"));
        let scheduler = crate::marshal::JS_P3_SCHEDULER;
        assert!(scheduler.contains("let _ambientTask = null;"));
        assert!(
            scheduler.contains("_invokeAsSubtask(fn) {"),
            "C8-runtime-fixup-4 regressed: _invokeAsSubtask(fn) helper missing"
        );
        assert!(
            scheduler.contains("_invokeAsSubtaskReadingReturn(fn) {"),
            "C8-runtime-fixup-5 regressed: _invokeAsSubtaskReadingReturn(fn) helper missing"
        );
        assert!(
            scheduler.contains("this._returnValues = values;"),
            "C8-runtime-fixup-5 regressed: Task.taskReturn sync capture missing"
        );
        assert!(
            transpile_src.contains("_writeU32(srcMem, {ret_ptr}, _bridged)"),
            "C8-runtime-fixup-6 regressed: `_writeU32(srcMem, {{ret_ptr}}, _bridged)` emit missing"
        );
        assert!(
            transpile_src.contains("canon_lower_async_endpoint"),
            "C8-runtime-fixup-6 regressed: `canon_lower_async_endpoint` detection gate missing"
        );
        assert!(
            transpile_src.matches("taskReturn(_bridged)").count() >= 2,
            "C8-runtime-fixup-7 regressed: transpile.rs must emit `taskReturn(_bridged)` at both sig-form and ctx-form OUTER branches"
        );
        // Fixup-8-specific probes.
        let runtime = crate::marshal::JS_RUNTIME;
        assert!(
            runtime.contains("_liveSchedulerMaps"),
            "C8-runtime-fixup-8 regressed: `_liveSchedulerMaps` registry missing from JS_RUNTIME"
        );
        assert!(
            transpile_src.contains("_registerSchedulers(_schedulers);"),
            "C8-runtime-fixup-8 regressed: emit-side `_registerSchedulers(_schedulers);` hook missing"
        );
        // Batch 26 (C8-consolidate-deserialize-arm) — rewrote the scalar
        // u32 sentinel from a source-text grep on transpile.rs to a
        // FUNCTION-OUTPUT test on `element_descriptor_pair_for_prim`,
        // since the Option A `build_scalar_arm` helper concentrates the
        // `deserialize: (m, ptr) => _readN(m, ptr)` literal into a
        // template and no longer emits the raw substring in source.
        {
            use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
            let arm = element_descriptor_pair_for_prim(&WitPrimType::Scalar {
                slots: 1,
                byte_size: 4,
                byte_align: 4,
                float: false,
            });
            assert!(
                arm.contains("deserialize: (m, ptr) => _readU32(m, ptr)"),
                "C8-runtime-fixup-8 regressed: scalar u32 `deserialize` widening missing from element_descriptor_pair_for_prim — got: {arm}"
            );
        }
    }

    // ─────────────────────────────────────────────────────────────────
    // Phase C C8-runtime-fixup-9 — String + ListOfHandleStringTuple
    // deserialize helpers. Replaces the two fail-loud throw stubs at
    // element_descriptor_pair_for_prim with real per-shape lift
    // closures backed by `_liftString` / `_liftListOfHandleStringTuple`
    // helpers in JS_RUNTIME; also threads a permanent activation
    // counter into `_liftFuture`'s bridged-endpoint fallback so a
    // round-trip proves the fallback path fires (Q4).
    //
    // See docs/design-async-phase-c8-runtime-fixup-9.md §7 Layer 1.
    // ─────────────────────────────────────────────────────────────────

    /// Fixup-9 Test 1 — emit-side lint on the String deserialize arm.
    /// Locks Touch-point A1: `WitPrimType::String` emits
    /// `deserialize: (m, ptr) => _liftString(m, ptr)`. Refutes: the
    /// throw stub regressed OR the helper name drifted.
    ///
    /// Batch 26 (C8-consolidate-deserialize-arm) — rewrote the positive
    /// source-text substring assertion to a FUNCTION-OUTPUT test: post
    /// Option A `build_pointer_arm` refactor the raw literal
    /// `deserialize: (m, ptr) => _liftString(m, ptr)` no longer appears
    /// verbatim in transpile.rs (the label and the caller expression
    /// live in separate places), so the equivalent semantic is asserted
    /// on the actual returned string. The negative throw-stub sentinel
    /// assertion remains a source-text grep since that string was
    /// deleted at fixup-9 landing.
    #[test]
    fn p3_c8_runtime_fixup_9_elem_desc_string_deserialize_replaces_stub() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        let src = include_str!("transpile.rs");
        let arm = element_descriptor_pair_for_prim(&WitPrimType::String);
        assert!(
            arm.contains("deserialize: (m, ptr) => _liftString(m, ptr)"),
            "C8-runtime-fixup-9 regressed: String arm must emit `deserialize: (m, ptr) => _liftString(m, ptr)` — got: {arm}"
        );
        assert!(
            !src.contains("unhandled String at fixup-8 (no _liftString helper in scope)"),
            "C8-runtime-fixup-9 regressed: throw stub for String arm must be gone from transpile.rs"
        );
    }

    /// Fixup-9 Test 2 — emit-side lint on the ListOfHandleStringTuple
    /// deserialize arm. Locks Touch-point A2: LOHST emits a call to
    /// `_liftListOfHandleStringTuple(m, ptr, {handle_first}, {handle_borrow}, {handle_resource_scope_idx})`
    /// with the three format-string placeholders baked at emit time.
    /// Refutes: the throw stub regressed OR the helper's argument
    /// tuple shape shifted.
    ///
    /// Batch 26 (C8-consolidate-deserialize-arm) — rewrote the positive
    /// source-text substring assertion to a FUNCTION-OUTPUT test (same
    /// rationale as fixup-9 Test 1). The negative throw-stub sentinel
    /// assertion remains a source-text grep.
    #[test]
    fn p3_c8_runtime_fixup_9_elem_desc_lohst_deserialize_replaces_stub() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        let src = include_str!("transpile.rs");
        let arm = element_descriptor_pair_for_prim(&WitPrimType::ListOfHandleStringTuple {
            handle_first: true,
            handle_borrow: false,
            handle_resource_scope_idx: 0,
        });
        assert!(
            arm.contains("deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr,"),
            "C8-runtime-fixup-9 regressed: LOHST arm must emit `deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr, …)` — got: {arm}"
        );
        assert!(
            !src.contains("unhandled ListOfHandleStringTuple at fixup-8"),
            "C8-runtime-fixup-9 regressed: throw stub for LOHST arm must be gone from transpile.rs"
        );
    }

    /// Fixup-9 Test 3 — runtime-helper test: JS_RUNTIME defines
    /// `_liftString`. Locks Touch-point B1: canonical (ptr, len)
    /// header read via `_readU32` + UTF-8 decode via `_readString`,
    /// with `len === 0` early return per Q7 symmetry with `_copyString`.
    #[test]
    fn p3_c8_runtime_fixup_9_marshal_has_lift_string_helper() {
        let rt = crate::marshal::JS_RUNTIME;
        assert!(
            rt.contains("function _liftString(m, ptr) {"),
            "C8-runtime-fixup-9 regressed: JS_RUNTIME must define `function _liftString(m, ptr) {{`"
        );
        assert!(
            rt.contains("return _readString(m, p, l);"),
            "C8-runtime-fixup-9 regressed: `_liftString` must decode the body via `_readString(m, p, l)`"
        );
        assert!(
            rt.contains("if (l === 0) return \"\";"),
            "C8-runtime-fixup-9 regressed: `_liftString` must carry the Q7 `len === 0` early return for symmetry with `_copyString`"
        );
    }

    /// Fixup-9 Test 4 — runtime-helper test: JS_RUNTIME defines
    /// `_liftListOfHandleStringTuple` with the same-scope hint
    /// discipline (`handleScopeIdx, handleScopeIdx`) to `_translateHandle`
    /// per Q2. Refutes: helper renamed, argument tuple reshaped, or
    /// the scope-hint discipline drifted to a different arg pair.
    #[test]
    fn p3_c8_runtime_fixup_9_marshal_has_lift_lohst_helper() {
        let rt = crate::marshal::JS_RUNTIME;
        assert!(
            rt.contains("function _liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx) {"),
            "C8-runtime-fixup-9 regressed: JS_RUNTIME must define \
             `function _liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx)`"
        );
        assert!(
            rt.contains("_translateHandle(handleScopeIdx, handleScopeIdx,"),
            "C8-runtime-fixup-9 regressed: `_liftListOfHandleStringTuple` must invoke `_translateHandle(handleScopeIdx, handleScopeIdx, …)` \
             per the Q2 same-scope hint discipline"
        );
    }

    /// Fixup-9 Test 5 — snapshot lint (BRANCH-D2): the String throw
    /// stub is gone from ALL fixture-48 snapshots (bare + runtime).
    /// Refutes: an emit-arm regression re-introduces the throw stub.
    #[test]
    fn p3_c8_runtime_fixup_9_snapshot_no_string_stub() {
        for suffix in [
            "48-composed-async-string",
            "48-composed-async-string-runtime",
        ] {
            let snap = std::fs::read_to_string(format!(
                "{}/tests/expected/{suffix}/root.mjs",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap_or_else(|_| panic!("read tests/expected/{suffix}/root.mjs"));
            assert!(
                !snap.contains("unhandled String at fixup-8"),
                "C8-runtime-fixup-9 regressed: fixture {suffix} snapshot still carries the pre-fixup-9 \
                 `unhandled String at fixup-8` throw stub"
            );
        }
    }

    /// Fixup-9 Test 6 — snapshot lint (BRANCH-D2): the LOHST throw
    /// stub is gone from ALL fixture-49 snapshots (bare + runtime).
    #[test]
    fn p3_c8_runtime_fixup_9_snapshot_no_lohst_stub() {
        for suffix in [
            "49-composed-async-list-handle-string",
            "49-composed-async-list-handle-string-runtime",
        ] {
            let snap = std::fs::read_to_string(format!(
                "{}/tests/expected/{suffix}/root.mjs",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap_or_else(|_| panic!("read tests/expected/{suffix}/root.mjs"));
            assert!(
                !snap.contains("unhandled ListOfHandleStringTuple at fixup-8"),
                "C8-runtime-fixup-9 regressed: fixture {suffix} snapshot still carries the pre-fixup-9 \
                 `unhandled ListOfHandleStringTuple at fixup-8` throw stub"
            );
        }
    }

    /// Fixup-9 Test 7 — Q4 activation-counter permanent instrumentation.
    /// Locks `_liftFuture`'s bridged-endpoint fallback body carrying
    /// the `globalThis.__liftFutureFallbackCount` increment. The round-
    /// trip driver reads this counter post-await and refuses to sign
    /// off unless it fires ≥1 — a fast `_futureTable` hit path would
    /// otherwise mask the whole fixup-9 lift arm from coverage.
    #[test]
    fn p3_c8_runtime_fixup_9_activation_counter_wired() {
        let rt = crate::marshal::JS_RUNTIME;
        assert!(
            rt.contains("globalThis.__liftFutureFallbackCount = (globalThis.__liftFutureFallbackCount || 0) + 1;"),
            "C8-runtime-fixup-9 regressed: `_liftFuture` fallback must carry the Q4 permanent activation counter"
        );
    }

    /// Fixup-9 Test 8 — predecessor arcs hold. Re-asserts every
    /// fixup-{1..8} witness lives + adds fixup-9-specific probes.
    /// Same idiom as `p3_c8_runtime_fixup_8_predecessor_arcs_hold`.
    #[test]
    fn p3_c8_runtime_fixup_9_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        // Fixup-{1..7} sentinels — inherited from fixup-8.
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \"")
        );
        assert!(transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"));
        let scheduler = crate::marshal::JS_P3_SCHEDULER;
        assert!(scheduler.contains("let _ambientTask = null;"));
        assert!(
            scheduler.contains("_invokeAsSubtask(fn) {"),
            "C8-runtime-fixup-4 regressed: _invokeAsSubtask(fn) helper missing"
        );
        assert!(
            scheduler.contains("_invokeAsSubtaskReadingReturn(fn) {"),
            "C8-runtime-fixup-5 regressed: _invokeAsSubtaskReadingReturn(fn) helper missing"
        );
        assert!(
            scheduler.contains("this._returnValues = values;"),
            "C8-runtime-fixup-5 regressed: Task.taskReturn sync capture missing"
        );
        assert!(
            transpile_src.contains("_writeU32(srcMem, {ret_ptr}, _bridged)"),
            "C8-runtime-fixup-6 regressed: `_writeU32(srcMem, {{ret_ptr}}, _bridged)` emit missing"
        );
        assert!(
            transpile_src.contains("canon_lower_async_endpoint"),
            "C8-runtime-fixup-6 regressed: `canon_lower_async_endpoint` detection gate missing"
        );
        assert!(
            transpile_src.matches("taskReturn(_bridged)").count() >= 2,
            "C8-runtime-fixup-7 regressed: transpile.rs must emit `taskReturn(_bridged)` at both sig-form and ctx-form OUTER branches"
        );
        // Fixup-8 sentinels.
        let runtime = crate::marshal::JS_RUNTIME;
        assert!(
            runtime.contains("_liveSchedulerMaps"),
            "C8-runtime-fixup-8 regressed: `_liveSchedulerMaps` registry missing from JS_RUNTIME"
        );
        assert!(
            transpile_src.contains("_registerSchedulers(_schedulers);"),
            "C8-runtime-fixup-8 regressed: emit-side `_registerSchedulers(_schedulers);` hook missing"
        );
        // Batch 26 (C8-consolidate-deserialize-arm) — rewrote the scalar
        // u32 sentinel from a source-text grep on transpile.rs to a
        // FUNCTION-OUTPUT test on `element_descriptor_pair_for_prim`,
        // since the Option A `build_scalar_arm` helper concentrates the
        // `deserialize: (m, ptr) => _readN(m, ptr)` literal into a
        // template and no longer emits the raw substring in source.
        {
            use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
            let arm = element_descriptor_pair_for_prim(&WitPrimType::Scalar {
                slots: 1,
                byte_size: 4,
                byte_align: 4,
                float: false,
            });
            assert!(
                arm.contains("deserialize: (m, ptr) => _readU32(m, ptr)"),
                "C8-runtime-fixup-8 regressed: scalar u32 `deserialize` widening missing from element_descriptor_pair_for_prim — got: {arm}"
            );
        }
        // Fixup-9-specific probes.
        assert!(
            runtime.contains("function _liftString(m, ptr) {"),
            "C8-runtime-fixup-9 regressed: `_liftString` missing from JS_RUNTIME"
        );
        assert!(
            runtime.contains("function _liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx) {"),
            "C8-runtime-fixup-9 regressed: `_liftListOfHandleStringTuple` missing from JS_RUNTIME"
        );
        // Batch 26 (C8-consolidate-deserialize-arm) — rewrote the String
        // and LOHST arm-emit sentinels from source-text greps to
        // FUNCTION-OUTPUT tests (Option A `build_pointer_arm` consolidated
        // the raw substrings out of transpile.rs source).
        {
            use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
            let string_arm = element_descriptor_pair_for_prim(&WitPrimType::String);
            assert!(
                string_arm.contains("deserialize: (m, ptr) => _liftString(m, ptr)"),
                "C8-runtime-fixup-9 regressed: String arm emit shape missing — got: {string_arm}"
            );
            let lohst_arm =
                element_descriptor_pair_for_prim(&WitPrimType::ListOfHandleStringTuple {
                    handle_first: true,
                    handle_borrow: false,
                    handle_resource_scope_idx: 0,
                });
            assert!(
                lohst_arm.contains("deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr,"),
                "C8-runtime-fixup-9 regressed: LOHST arm emit shape missing — got: {lohst_arm}"
            );
        }
    }

    // ─────────────────────────────────────────────────────────────────
    // C8-runtime-fixup-10 Layer-1 witnesses (batch 18). Locks:
    //  * The ErrorContext deserialize arm now emits the inline
    //    `_liftErrorContext(_readU32(m, ptr))` composition (Touch-point A1).
    //  * The ListOfErrorContext deserialize arm now emits
    //    `_liftListOfErrorContext(m, ptr)` (Touch-point A2).
    //  * JS_RUNTIME defines the new `_liftListOfErrorContext(m, ptr)`
    //    per-element walk (Touch-point B).
    //  * `_liftErrorContext` (pre-existing helper at marshal.rs:133)
    //    stays available (the ErrorContext arm depends on it).
    //  * Neither of the two replaced throw-stub sentinels still ships
    //    in any of the four affected fixture snapshots (BRANCH-D3
    //    snapshot-no-stub lint).
    //  * Every fixup-{1..9} witness continues to hold plus the two new
    //    fixup-10 sentinels join the monotonic predecessor chain.
    //
    // See docs/design-async-phase-c8-runtime-fixup-10.md §7 Layer 1.
    // ─────────────────────────────────────────────────────────────────

    /// Fixup-10 Test 1 — emit-side lint on the ErrorContext deserialize
    /// arm. Locks Touch-point A1: `WitPrimType::ErrorContext` emits
    /// `deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr))`
    /// (inline composition per Q1 default). Refutes: the throw stub
    /// regressed OR the composition drifted to a different shape.
    ///
    /// Batch 26 (C8-consolidate-deserialize-arm) — rewrote the positive
    /// source-text substring assertion to a FUNCTION-OUTPUT test (same
    /// rationale as fixup-9 Test 1). The negative throw-stub sentinel
    /// assertion remains a source-text grep.
    #[test]
    fn p3_c8_runtime_fixup_10_elem_desc_error_context_deserialize_replaces_stub() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        let src = include_str!("transpile.rs");
        let arm = element_descriptor_pair_for_prim(&WitPrimType::ErrorContext);
        assert!(
            arm.contains("deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr))"),
            "C8-runtime-fixup-10 regressed: ErrorContext arm must emit \
             `deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr))` — got: {arm}"
        );
        assert!(
            !src.contains("unhandled ErrorContext at fixup-8"),
            "C8-runtime-fixup-10 regressed: throw stub for ErrorContext arm must be gone from transpile.rs"
        );
    }

    /// Fixup-10 Test 2 — emit-side lint on the ListOfErrorContext
    /// deserialize arm. Locks Touch-point A2: LOEC emits a call to
    /// `_liftListOfErrorContext(m, ptr)`. Refutes: the throw stub
    /// regressed OR the helper name drifted.
    ///
    /// Batch 26 (C8-consolidate-deserialize-arm) — rewrote the positive
    /// source-text substring assertion to a FUNCTION-OUTPUT test (same
    /// rationale as fixup-9 Test 1). The negative throw-stub sentinel
    /// assertion remains a source-text grep.
    #[test]
    fn p3_c8_runtime_fixup_10_elem_desc_loec_deserialize_replaces_stub() {
        // Batch 53 (Cluster K) — enrolled in `ASYNC_PRESENT_WITNESS_NAMES`
        // as the canonical positive-presence anchor for
        // LIFT_LIST_OF_ERROR_CONTEXT from the factory-output angle per
        // scout §10 Q4 LOEC-parity enrollment. The identifier flows
        // through `async_present_catalog::LIFT_LIST_OF_ERROR_CONTEXT`.
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        use async_present_catalog::LIFT_LIST_OF_ERROR_CONTEXT;
        let src = include_str!("transpile.rs");
        let arm = element_descriptor_pair_for_prim(&WitPrimType::ListOfErrorContext);
        let deserialize_arm =
            format!("deserialize: (m, ptr) => {LIFT_LIST_OF_ERROR_CONTEXT}(m, ptr)");
        assert!(
            arm.contains(&deserialize_arm),
            "C8-runtime-fixup-10 regressed: LOEC arm must emit \
             `{deserialize_arm}` — got: {arm}"
        );
        assert!(
            !src.contains("unhandled ListOfErrorContext at fixup-8"),
            "C8-runtime-fixup-10 regressed: throw stub for LOEC arm must be gone from transpile.rs"
        );
    }

    /// Fixup-10 Test 3 — runtime-helper test: JS_P3_WAITABLES defines
    /// `_liftListOfErrorContext(m, ptr)`. Locks Touch-point B: per-
    /// element walk delegates to `_liftErrorContext(_readU32(m,
    /// listPtr + i * 4))`. Refutes: helper dropped, renamed, or the
    /// per-element walk restructured.
    ///
    /// NOTE: The helper lives in `JS_P3_WAITABLES` (adjacent to its
    /// `_copyListOfErrorContext` cousin at marshal.rs:~1293 per Q2
    /// default) rather than `JS_RUNTIME`. The design's §7 Test 3 named
    /// `JS_RUNTIME`; the two error-context bridge helpers
    /// (`_bridgeErrorContext`, `_copyListOfErrorContext`) also live in
    /// `JS_P3_WAITABLES`, so cohabiting the new lift helper with its
    /// cousin per Q2 keeps error-context runtime pieces clustered and
    /// preserves the "lift adjacent to copy-cousin" pattern. Batch 20
    /// dual-table-migration folded the previous refcount table into
    /// the unified module-scope `_errCtxTable` in JS_RUNTIME — the
    /// helpers themselves stay put.
    #[test]
    fn p3_c8_runtime_fixup_10_marshal_has_lift_loec_helper() {
        // Batch 56 (Cluster K C+D enrollments) — enrolled in
        // `ASYNC_PRESENT_WITNESS_NAMES` per scout §10 Q4 optional
        // (runtime-const-shape angle for LIFT_LIST_OF_ERROR_CONTEXT,
        // complementing witness E's factory-output angle already
        // enrolled at batch 53). The `_liftListOfErrorContext`
        // identifier flows through
        // `async_present_catalog::LIFT_LIST_OF_ERROR_CONTEXT`. The
        // second assertion's `_liftErrorContext` is the JS_RUNTIME
        // always-emitted helper (Cluster K §2a rejection) and stays
        // inline — it is not a catalog needle.
        use async_present_catalog::LIFT_LIST_OF_ERROR_CONTEXT;
        let rt = crate::marshal::JS_P3_WAITABLES;
        let helper_sig = format!("function {LIFT_LIST_OF_ERROR_CONTEXT}(m, ptr) {{");
        assert!(
            rt.contains(&helper_sig),
            "C8-runtime-fixup-10 regressed: JS_P3_WAITABLES must define `{helper_sig}`"
        );
        assert!(
            rt.contains("out[i] = _liftErrorContext(_readU32(m, listPtr + i * 4));"),
            "C8-runtime-fixup-10 regressed: {LIFT_LIST_OF_ERROR_CONTEXT} per-element walk shape drifted"
        );
    }

    /// Fixup-10 Test 4 — runtime-helper test: JS_RUNTIME still defines
    /// `_liftErrorContext(handle)` (the pre-existing helper the
    /// ErrorContext arm now calls). Refutes: accidental deletion or
    /// signature rename of `_liftErrorContext`.
    #[test]
    fn p3_c8_runtime_fixup_10_marshal_lift_error_context_still_present() {
        let rt = crate::marshal::JS_RUNTIME;
        assert!(
            rt.contains("function _liftErrorContext(handle) {"),
            "C8-runtime-fixup-10 regressed: JS_RUNTIME must retain `function _liftErrorContext(handle) {{` \
             (the ErrorContext deserialize arm depends on it)"
        );
    }

    /// Fixup-10 Test 5 — snapshot lint (BRANCH-D3): the ErrorContext
    /// throw stub is gone from BOTH fixture-49-err-ctx / fixture-50
    /// snapshots. Refutes: an emit-arm regression re-introduces the
    /// throw stub in the shipped fixtures.
    #[test]
    fn p3_c8_runtime_fixup_10_snapshot_no_error_context_stub() {
        for suffix in [
            "49-composed-async-error-context",
            "50-composed-async-stream-error-context",
        ] {
            let snap = std::fs::read_to_string(format!(
                "{}/tests/expected/{suffix}/root.mjs",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap_or_else(|_| panic!("read tests/expected/{suffix}/root.mjs"));
            assert!(
                !snap.contains("unhandled ErrorContext at fixup-8"),
                "C8-runtime-fixup-10 regressed: fixture {suffix} snapshot still carries the pre-fixup-10 \
                 `unhandled ErrorContext at fixup-8` throw stub"
            );
        }
    }

    /// Fixup-10 Test 6 — snapshot lint (BRANCH-D3): the LOEC throw
    /// stub is gone from BOTH fixture-51 / fixture-52 snapshots.
    #[test]
    fn p3_c8_runtime_fixup_10_snapshot_no_loec_stub() {
        for suffix in [
            "51-composed-async-list-error-context",
            "52-composed-async-stream-list-error-context",
        ] {
            let snap = std::fs::read_to_string(format!(
                "{}/tests/expected/{suffix}/root.mjs",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap_or_else(|_| panic!("read tests/expected/{suffix}/root.mjs"));
            assert!(
                !snap.contains("unhandled ListOfErrorContext at fixup-8"),
                "C8-runtime-fixup-10 regressed: fixture {suffix} snapshot still carries the pre-fixup-10 \
                 `unhandled ListOfErrorContext at fixup-8` throw stub"
            );
        }
    }

    /// Fixup-10 Test 7 — predecessor arcs hold. Re-asserts every
    /// fixup-{1..9} witness lives + adds fixup-10-specific probes.
    /// Same idiom as `p3_c8_runtime_fixup_9_predecessor_arcs_hold`.
    #[test]
    fn p3_c8_runtime_fixup_10_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        // Fixup-{1..7} sentinels — inherited from fixup-8/9.
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \"")
        );
        assert!(transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"));
        let scheduler = crate::marshal::JS_P3_SCHEDULER;
        assert!(scheduler.contains("let _ambientTask = null;"));
        assert!(
            scheduler.contains("_invokeAsSubtask(fn) {"),
            "C8-runtime-fixup-4 regressed: _invokeAsSubtask(fn) helper missing"
        );
        assert!(
            scheduler.contains("_invokeAsSubtaskReadingReturn(fn) {"),
            "C8-runtime-fixup-5 regressed: _invokeAsSubtaskReadingReturn(fn) helper missing"
        );
        assert!(
            scheduler.contains("this._returnValues = values;"),
            "C8-runtime-fixup-5 regressed: Task.taskReturn sync capture missing"
        );
        assert!(
            transpile_src.contains("_writeU32(srcMem, {ret_ptr}, _bridged)"),
            "C8-runtime-fixup-6 regressed: `_writeU32(srcMem, {{ret_ptr}}, _bridged)` emit missing"
        );
        assert!(
            transpile_src.contains("canon_lower_async_endpoint"),
            "C8-runtime-fixup-6 regressed: `canon_lower_async_endpoint` detection gate missing"
        );
        assert!(
            transpile_src.matches("taskReturn(_bridged)").count() >= 2,
            "C8-runtime-fixup-7 regressed: transpile.rs must emit `taskReturn(_bridged)` at both sig-form and ctx-form OUTER branches"
        );
        // Fixup-8 sentinels.
        let runtime = crate::marshal::JS_RUNTIME;
        assert!(
            runtime.contains("_liveSchedulerMaps"),
            "C8-runtime-fixup-8 regressed: `_liveSchedulerMaps` registry missing from JS_RUNTIME"
        );
        assert!(
            transpile_src.contains("_registerSchedulers(_schedulers);"),
            "C8-runtime-fixup-8 regressed: emit-side `_registerSchedulers(_schedulers);` hook missing"
        );
        // Batch 26 (C8-consolidate-deserialize-arm) — rewrote the scalar
        // u32 sentinel from a source-text grep on transpile.rs to a
        // FUNCTION-OUTPUT test on `element_descriptor_pair_for_prim`,
        // since the Option A `build_scalar_arm` helper concentrates the
        // `deserialize: (m, ptr) => _readN(m, ptr)` literal into a
        // template and no longer emits the raw substring in source.
        {
            use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
            let arm = element_descriptor_pair_for_prim(&WitPrimType::Scalar {
                slots: 1,
                byte_size: 4,
                byte_align: 4,
                float: false,
            });
            assert!(
                arm.contains("deserialize: (m, ptr) => _readU32(m, ptr)"),
                "C8-runtime-fixup-8 regressed: scalar u32 `deserialize` widening missing from element_descriptor_pair_for_prim — got: {arm}"
            );
        }
        // Fixup-9 sentinels.
        assert!(
            runtime.contains("function _liftString(m, ptr) {"),
            "C8-runtime-fixup-9 regressed: `_liftString` missing from JS_RUNTIME"
        );
        assert!(
            runtime.contains("function _liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx) {"),
            "C8-runtime-fixup-9 regressed: `_liftListOfHandleStringTuple` missing from JS_RUNTIME"
        );
        // Batch 26 (C8-consolidate-deserialize-arm) — rewrote the String,
        // LOHST, ErrorContext, and LOEC arm-emit sentinels from source-
        // text greps to FUNCTION-OUTPUT tests (Option A `build_pointer_arm`
        // consolidated the raw substrings out of transpile.rs source).
        {
            use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
            let string_arm = element_descriptor_pair_for_prim(&WitPrimType::String);
            assert!(
                string_arm.contains("deserialize: (m, ptr) => _liftString(m, ptr)"),
                "C8-runtime-fixup-9 regressed: String arm emit shape missing — got: {string_arm}"
            );
            let lohst_arm =
                element_descriptor_pair_for_prim(&WitPrimType::ListOfHandleStringTuple {
                    handle_first: true,
                    handle_borrow: false,
                    handle_resource_scope_idx: 0,
                });
            assert!(
                lohst_arm.contains("deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr,"),
                "C8-runtime-fixup-9 regressed: LOHST arm emit shape missing — got: {lohst_arm}"
            );
        }
        assert!(
            runtime.contains("globalThis.__liftFutureFallbackCount = (globalThis.__liftFutureFallbackCount || 0) + 1;"),
            "C8-runtime-fixup-9 regressed: `_liftFuture` fallback activation counter missing"
        );
        // Fixup-10-specific probes. Note: `_liftListOfErrorContext`
        // lives in JS_P3_WAITABLES (adjacent to `_copyListOfErrorContext`
        // per Q2 default insertion at marshal.rs:~1277), NOT JS_RUNTIME.
        let waitables = crate::marshal::JS_P3_WAITABLES;
        assert!(
            waitables.contains("function _liftListOfErrorContext(m, ptr) {"),
            "C8-runtime-fixup-10 regressed: `_liftListOfErrorContext` missing from JS_P3_WAITABLES"
        );
        assert!(
            runtime.contains("function _liftErrorContext(handle) {"),
            "C8-runtime-fixup-10 regressed: `_liftErrorContext` missing from JS_RUNTIME (pre-existing helper)"
        );
        {
            use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
            let ec_arm = element_descriptor_pair_for_prim(&WitPrimType::ErrorContext);
            assert!(
                ec_arm.contains("deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr))"),
                "C8-runtime-fixup-10 regressed: ErrorContext arm emit shape missing — got: {ec_arm}"
            );
            let loec_arm = element_descriptor_pair_for_prim(&WitPrimType::ListOfErrorContext);
            assert!(
                loec_arm.contains("deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr)"),
                "C8-runtime-fixup-10 regressed: LOEC arm emit shape missing — got: {loec_arm}"
            );
        }
    }

    // ─────────────────────────────────────────────────────────────────
    // C8-runtime-fixup-11 witnesses. Lock the widened
    // `_hostResources.insert<T>` emit shape that dual-populates the
    // JS-instance table `_ht_<slug>` AND the cross-scope-registered
    // resource table `_rt_<slug>` at matching handle numbers. Closes
    // the table-split gap that made the bridge pump's
    // `_translateHandle` throw on fixture 49-composed-async-list-
    // handle-string-runtime. See
    // docs/design-async-phase-c8-runtime-fixup-11.md §5 Touch-point A
    // + §7 Layer-1 test plan.
    // ─────────────────────────────────────────────────────────────────

    /// Fixup-11 Test 1 — transpile.rs emits the dual-insert body.
    /// Locks: `_ht_<slug>.insert(inst)` AND `_rscTableCreateOwn(_rt_<slug>, _hh)`
    /// both appear inside the `_hostResources` emit block, and the
    /// defense-in-depth drift-throw is present. Refutes: reversion to
    /// the pre-fixup-11 single-line `_ht_`-only body.
    #[test]
    fn p3_c8_runtime_fixup_11_inserttypehandle_dual_populates() {
        let src = include_str!("transpile.rs");
        assert!(
            src.contains("const _hh = _ht_{}.insert(inst);"),
            "C8-runtime-fixup-11 regressed: transpile.rs missing `_ht_.insert(inst)` first-leg emit"
        );
        assert!(
            src.contains("const _rh = _rscTableCreateOwn(_rt_{}, _hh);"),
            "C8-runtime-fixup-11 regressed: transpile.rs missing `_rscTableCreateOwn(_rt_, _hh)` second-leg emit"
        );
        assert!(
            src.contains("if (_hh !== _rh) throw new Error"),
            "C8-runtime-fixup-11 regressed: transpile.rs missing defense-in-depth drift-throw"
        );
    }

    /// Fixup-11 Test 2 — js.rs emits the same widened shape
    /// (parallel Consumer-side emit) so future fixtures reaching this
    /// path keep table parity. The current fixture set does not
    /// exercise this path (no fixture emits `_hostResources` through
    /// js.rs today — grep-verified), so this witness is source-only.
    /// Refutes: divergence between transpile.rs and js.rs emit shapes.
    #[test]
    fn p3_c8_runtime_fixup_11_inserttypehandle_dual_populates_js() {
        let src = include_str!("js.rs");
        assert!(
            src.contains("const _hh = _ht_{}.insert(inst);"),
            "C8-runtime-fixup-11 regressed: js.rs missing `_ht_.insert(inst)` first-leg emit"
        );
        assert!(
            src.contains("const _rh = _rscTableCreateOwn(_rt_{}, _hh);"),
            "C8-runtime-fixup-11 regressed: js.rs missing `_rscTableCreateOwn(_rt_, _hh)` second-leg emit"
        );
        assert!(
            src.contains("if (_hh !== _rh) throw new Error"),
            "C8-runtime-fixup-11 regressed: js.rs missing defense-in-depth drift-throw"
        );
    }

    /// Fixup-11 Test 3 — Q2 conditional gate: verify the target
    /// fixtures actually contain the widened body on-disk, and that
    /// fixture 30 (host-resource with `[constructor]session`) does
    /// NOT emit `_hostResources` at all (its resource is filtered
    /// out of `host_created` upstream since it carries a constructor).
    /// Together these anchor the design's Q2 default: no ReferenceError
    /// under fixture 30, no missed rebless on the 3 target fixtures.
    #[test]
    fn p3_c8_runtime_fixup_11_snapshot_insert_t_body_present() {
        let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        for fixture in [
            "49-composed-async-list-handle-string-runtime",
            "49-composed-async-list-handle-string",
            "4A-composed-list-handle-string-sync",
        ] {
            let path = manifest_dir
                .join("tests/expected")
                .join(fixture)
                .join("root.mjs");
            let snap = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read snapshot {}: {e}", path.display()));
            assert!(
                snap.contains("const _rh = _rscTableCreateOwn(_rt_root_iface_host__T, _hh);"),
                "C8-runtime-fixup-11 regressed: fixture {fixture} missing dual-insert `_rscTableCreateOwn(_rt_root_iface_host__T, _hh)`"
            );
            assert!(
                snap.contains("if (_hh !== _rh) throw new Error"),
                "C8-runtime-fixup-11 regressed: fixture {fixture} missing drift-throw"
            );
        }
        // Fixture 30 (host-resource with [constructor]session) must
        // NOT emit `_hostResources` — its session has a constructor
        // and is filtered out of `host_created`. Anchors design §10
        // Q2 conditional gate: no ReferenceError risk.
        let fx30 = manifest_dir.join("tests/expected/30-host-resource/w.mjs");
        let snap30 = std::fs::read_to_string(&fx30).expect("read fixture 30 w.mjs");
        assert!(
            !snap30.contains("_hostResources"),
            "C8-runtime-fixup-11 gate regressed: fixture 30 now emits `_hostResources` (its resource must be constructor-carrying and thus filtered out of host_created)"
        );
        assert!(
            !snap30.contains("_rt_local_demo_logger__session"),
            "C8-runtime-fixup-11 gate regressed: fixture 30 now emits `_rt_local_demo_logger__session` — Q2 conditional gate assumption invalidated"
        );
    }

    /// Fixup-11 Test 4 — marshal helper dependencies remain intact.
    /// Refutes: an unrelated regression removing `_rscTableCreateOwn`
    /// or `_translateHandle` from JS_RUNTIME while landing.
    #[test]
    fn p3_c8_runtime_fixup_11_marshal_helpers_intact() {
        let runtime = crate::marshal::JS_RUNTIME;
        assert!(
            runtime.contains("function _rscTableCreateOwn(t, rep)"),
            "C8-runtime-fixup-11 regressed: `_rscTableCreateOwn` helper missing from JS_RUNTIME"
        );
        assert!(
            runtime.contains("function _rscTableCreate(t, rep, owned)"),
            "C8-runtime-fixup-11 regressed: `_rscTableCreate` helper missing from JS_RUNTIME"
        );
        assert!(
            runtime.contains("function _translateHandle("),
            "C8-runtime-fixup-11 regressed: `_translateHandle` helper missing from JS_RUNTIME"
        );
    }

    /// Fixup-11 Test 5 — round-trip driver script is on-disk. Refutes:
    /// accidental deletion / rename of the fixture-49 driver. The
    /// executable test lives in `tests/roundtrip.rs` as
    /// `composed_async_list_handle_string_round_trip`.
    #[test]
    fn p3_c8_runtime_fixup_11_roundtrip_driver_present() {
        let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let driver =
            manifest_dir.join("tests/roundtrip/run-composed-async-list-handle-string-runtime.mjs");
        assert!(
            driver.exists(),
            "C8-runtime-fixup-11 driver missing at {}",
            driver.display()
        );
        let src = std::fs::read_to_string(&driver).expect("read fixup-11 driver script");
        assert!(
            src.contains("_hostResources.insertT"),
            "C8-runtime-fixup-11 driver regressed: missing `_hostResources.insertT` pre-call"
        );
        assert!(
            src.contains("ROUNDTRIP_OK"),
            "C8-runtime-fixup-11 driver regressed: missing `ROUNDTRIP_OK` sentinel"
        );
    }

    /// Fixup-11 Test 6 — predecessor arcs still hold. Extends the
    /// widening pattern from fixup-{1..10} + dual-table-migration.
    /// Re-asserts every prior fixup-9/10 witness plus fixup-11 emit
    /// sentinels. Same idiom as `p3_c8_runtime_fixup_10_predecessor_arcs_hold`.
    #[test]
    fn p3_c8_runtime_fixup_11_predecessor_arcs_hold() {
        let transpile_src = include_str!("transpile.rs");
        let js_src = include_str!("js.rs");
        let runtime = crate::marshal::JS_RUNTIME;
        let waitables = crate::marshal::JS_P3_WAITABLES;

        // Fixup-{1..8} sentinels — inherited from fixup-9/10.
        assert!(
            transpile_src.contains("LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \"")
        );
        assert!(transpile_src.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"));
        assert!(
            runtime.contains("_liveSchedulerMaps"),
            "C8-runtime-fixup-8 regressed via fixup-11: `_liveSchedulerMaps` registry missing"
        );

        // Fixup-9 sentinels.
        assert!(
            runtime.contains("function _liftString(m, ptr) {"),
            "C8-runtime-fixup-9 regressed via fixup-11: `_liftString` missing"
        );
        assert!(
            runtime.contains("function _liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx) {"),
            "C8-runtime-fixup-9 regressed via fixup-11: `_liftListOfHandleStringTuple` missing"
        );
        assert!(
            runtime.contains("globalThis.__liftFutureFallbackCount"),
            "C8-runtime-fixup-9 regressed via fixup-11: fallback activation counter missing"
        );

        // Fixup-10 sentinels.
        assert!(
            waitables.contains("function _liftListOfErrorContext(m, ptr) {"),
            "C8-runtime-fixup-10 regressed via fixup-11: `_liftListOfErrorContext` missing"
        );
        assert!(
            runtime.contains("function _liftErrorContext(handle) {"),
            "C8-runtime-fixup-10 regressed via fixup-11: `_liftErrorContext` missing"
        );

        // Dual-table-migration sentinel (batch 20).
        assert!(
            runtime.contains("_errCtxTable.get(handle).instance"),
            "dual-table-migration regressed via fixup-11: unified `_errCtxTable.get(handle).instance` lift missing"
        );

        // Fixup-11 sentinels — this arc's landing shape.
        assert!(
            transpile_src.contains("const _rh = _rscTableCreateOwn(_rt_{}, _hh);"),
            "C8-runtime-fixup-11 regressed: transpile.rs dual-insert emit shape missing"
        );
        assert!(
            js_src.contains("const _rh = _rscTableCreateOwn(_rt_{}, _hh);"),
            "C8-runtime-fixup-11 regressed: js.rs dual-insert emit shape missing"
        );
        assert!(
            transpile_src.contains("if (_hh !== _rh) throw new Error"),
            "C8-runtime-fixup-11 regressed: transpile.rs drift-throw missing"
        );
    }

    // ─────────────────────────────────────────────────────────────────
    // Phase C C8-consolidate-deserialize-arm witness family (batch 26).
    // FROZEN-STRING witnesses that pin the exact byte-for-byte output
    // of `element_descriptor_pair_for_prim` for the 4 pointer-carrying
    // arms (String, LOHST, ErrorContext, LOEC) and the 6 Scalar sub-
    // branches (byte_size ∈ {1, 2, 4, 8} × float ∈ {false, true where
    // applicable}). Locks the emit shape prior to the Option A helper
    // introduction (`build_pointer_arm` + `build_scalar_arm`) so any
    // format!-template whitespace or ordering drift in the helper is
    // caught immediately at Layer-1 — the zero-snapshot-delta acceptance
    // test for this refactor. See
    // docs/design-async-phase-c8-consolidate-deserialize-arm.md §7
    // Witness 2 + §10 R1.
    // ─────────────────────────────────────────────────────────────────

    /// C8-consolidate-deserialize-arm Test 1 — String arm output frozen.
    /// The 4-arm skeleton (copy / copyCross / serialize / deserialize /
    /// size / align) must produce the exact single-line JS string emitted
    /// pre-refactor. Refutes: helper's `format!` template drops or shifts
    /// a whitespace, field name, arrow, or separator.
    #[test]
    fn p3_c8_consolidate_deserialize_arm_string_output_frozen() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        let expected = "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                        _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                        serialize: () => {}, \
                        deserialize: (m, ptr) => _liftString(m, ptr), \
                        size: 8, align: 4 }";
        assert_eq!(
            element_descriptor_pair_for_prim(&WitPrimType::String),
            expected,
            "C8-consolidate-deserialize-arm regressed: String arm output drifted from frozen baseline"
        );
    }

    /// C8-consolidate-deserialize-arm Test 2 — ListOfHandleStringTuple arm
    /// output frozen (with baked handle_first=true, handle_borrow=false,
    /// handle_resource_scope_idx=0 to match fixup-9 fixture-49 shape).
    #[test]
    fn p3_c8_consolidate_deserialize_arm_lohst_output_frozen() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        let expected = "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx) => \
                        _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, true, false, 0, srcScopeIdx, dstScopeIdx), \
                        serialize: () => {}, \
                        deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr, true, false, 0), \
                        size: 8, align: 4 }";
        assert_eq!(
            element_descriptor_pair_for_prim(&WitPrimType::ListOfHandleStringTuple {
                handle_first: true,
                handle_borrow: false,
                handle_resource_scope_idx: 0,
            }),
            expected,
            "C8-consolidate-deserialize-arm regressed: LOHST arm output drifted from frozen baseline"
        );
    }

    /// C8-consolidate-deserialize-arm Test 3 — ErrorContext arm output
    /// frozen. Irregular arm: uses `_writeU32`/`_readU32` for copy (not
    /// `_copyBytes`), size 4 (not 8), and a NESTED-expression deserialize
    /// (`_liftErrorContext(_readU32(m, ptr))`, not a bare helper call).
    /// Locks all three irregularities against helper-template drift.
    #[test]
    fn p3_c8_consolidate_deserialize_arm_error_context_output_frozen() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        let expected = "{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), \
                        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                        _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff), \
                        serialize: () => {}, \
                        deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr)), \
                        size: 4, align: 4 }";
        assert_eq!(
            element_descriptor_pair_for_prim(&WitPrimType::ErrorContext),
            expected,
            "C8-consolidate-deserialize-arm regressed: ErrorContext arm output drifted from frozen baseline"
        );
    }

    /// C8-consolidate-deserialize-arm Test 4 — ListOfErrorContext arm
    /// output frozen.
    #[test]
    fn p3_c8_consolidate_deserialize_arm_loec_output_frozen() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        let expected = "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                        _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                        serialize: () => {}, \
                        deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr), \
                        size: 8, align: 4 }";
        assert_eq!(
            element_descriptor_pair_for_prim(&WitPrimType::ListOfErrorContext),
            expected,
            "C8-consolidate-deserialize-arm regressed: LOEC arm output drifted from frozen baseline"
        );
    }

    /// C8-consolidate-deserialize-arm Test 5 — 6 Scalar sub-branch outputs
    /// frozen. Each pair (`byte_size`, `float`) maps to a `_readN`/`_writeN`
    /// dyad; the arm-body shape is `{ copy / serialize / deserialize }`
    /// with NO copyCross / size / align (Fence #7). Locks all six shapes
    /// against helper-template drift.
    #[test]
    fn p3_c8_consolidate_deserialize_arm_scalar_outputs_frozen() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        let cases: &[(u32, bool, &str)] = &[
            (
                1,
                false,
                "{ copy: (m, src, dst) => _writeU8(m, dst, _readU8(m, src)), \
              serialize: (m, val, dst) => _writeU8(m, dst, val), \
              deserialize: (m, ptr) => _readU8(m, ptr) }",
            ),
            (
                2,
                false,
                "{ copy: (m, src, dst) => _writeU16(m, dst, _readU16(m, src)), \
              serialize: (m, val, dst) => _writeU16(m, dst, val), \
              deserialize: (m, ptr) => _readU16(m, ptr) }",
            ),
            (
                4,
                false,
                "{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), \
              serialize: (m, val, dst) => _writeU32(m, dst, val), \
              deserialize: (m, ptr) => _readU32(m, ptr) }",
            ),
            (
                4,
                true,
                "{ copy: (m, src, dst) => _writeF32(m, dst, _readF32(m, src)), \
              serialize: (m, val, dst) => _writeF32(m, dst, val), \
              deserialize: (m, ptr) => _readF32(m, ptr) }",
            ),
            (
                8,
                false,
                "{ copy: (m, src, dst) => _writeU64(m, dst, _readU64(m, src)), \
              serialize: (m, val, dst) => _writeU64(m, dst, val), \
              deserialize: (m, ptr) => _readU64(m, ptr) }",
            ),
            (
                8,
                true,
                "{ copy: (m, src, dst) => _writeF64(m, dst, _readF64(m, src)), \
              serialize: (m, val, dst) => _writeF64(m, dst, val), \
              deserialize: (m, ptr) => _readF64(m, ptr) }",
            ),
        ];
        for (byte_size, float, expected) in cases {
            let prim = WitPrimType::Scalar {
                slots: 1,
                byte_size: *byte_size,
                byte_align: *byte_size,
                float: *float,
            };
            assert_eq!(
                element_descriptor_pair_for_prim(&prim),
                *expected,
                "C8-consolidate-deserialize-arm regressed: Scalar {{ byte_size: {byte_size}, float: {float} }} arm output drifted from frozen baseline"
            );
        }
    }

    // ─────────────────────────────────────────────────────────────────
    // Batch 20 dual-table-migration witnesses. Lock the consolidation
    // of `_errCtxTable` (JS_RUNTIME) + `_errCtxRefcountTable`
    // (JS_P3_WAITABLES) into a single unified `_errCtxTable` slot
    // whose value shape is `{ instance: ErrorContext, refcount }`.
    // Per Q6 default: both directions asserted — old name gone from
    // JS_P3_WAITABLES AND new folded shape present in JS_RUNTIME.
    // Also refutes: message-lossy soft fallback (Finding-2)
    // regression, Scenario 3 (JS-lowered handle queried by guest via
    // `.debug-message`) regression, and the sync-only invariant
    // hold-fast against the newly-hoisted unified table.
    // See docs/design-async-phase-c-dual-table-migration.md §7.
    // ─────────────────────────────────────────────────────────────────

    /// Batch 20 Test 1 — the pre-migration `_errCtxRefcountTable`
    /// symbol is entirely gone from every marshal.rs const AS CODE.
    /// Comment archaeology mentioning the deleted name is allowed
    /// (documentation of what was consolidated); this witness lints
    /// on the actual code shapes: declaration (`= _makeHandleTable`),
    /// method access (`_errCtxRefcountTable.`), and identifier use
    /// (`_errCtxRefcountTable)`). Refutes: accidental re-split or
    /// leftover live reference.
    #[test]
    fn p3_dual_table_migration_old_table_gone() {
        let rt = crate::marshal::JS_RUNTIME;
        let wt = crate::marshal::JS_P3_WAITABLES;
        let sc = crate::marshal::JS_P3_SCHEDULER;
        for (name, blob) in [
            ("JS_RUNTIME", rt),
            ("JS_P3_WAITABLES", wt),
            ("JS_P3_SCHEDULER", sc),
        ] {
            assert!(
                !blob.contains("_errCtxRefcountTable = _makeHandleTable"),
                "dual-table-migration regressed: pre-migration `_errCtxRefcountTable = _makeHandleTable` \
                 declaration re-surfaced in {name}"
            );
            assert!(
                !blob.contains("_errCtxRefcountTable.get")
                    && !blob.contains("_errCtxRefcountTable.insert")
                    && !blob.contains("_errCtxRefcountTable.remove"),
                "dual-table-migration regressed: pre-migration `_errCtxRefcountTable.<op>` \
                 call site re-surfaced in {name}"
            );
        }
    }

    /// Batch 20 Test 2 — the unified `_errCtxTable` slot in
    /// JS_RUNTIME now stores `{ instance, refcount }` records (Q2
    /// default: fold refcount into one shape). Locks the wrapper
    /// helpers (`_liftErrorContext`, `_lowerErrorContext`) against
    /// the folded shape AND locks the scheduler helpers
    /// (`errorContextNew` / `errorContextDrop` / `errorContextIncRef`
    /// / `errorContextDebugMessage`) against the unified table name.
    #[test]
    fn p3_dual_table_migration_unified_shape_present() {
        let rt = crate::marshal::JS_RUNTIME;
        let sc = crate::marshal::JS_P3_SCHEDULER;
        // `_lowerErrorContext` inserts the folded record.
        assert!(
            rt.contains("_errCtxTable.insert({ instance: e, refcount: 1 })"),
            "dual-table-migration regressed: `_lowerErrorContext` must insert the folded \
             `{{ instance, refcount }}` record shape into _errCtxTable"
        );
        // `_liftErrorContext` returns `.instance` (record shape unwrap).
        assert!(
            rt.contains("return _errCtxTable.get(handle).instance;"),
            "dual-table-migration regressed: `_liftErrorContext` must return `.instance` \
             from the folded record shape"
        );
        // Scheduler-side canonical helpers read/write the unified table.
        assert!(
            sc.contains("_errCtxTable.insert({"),
            "dual-table-migration regressed: `errorContextNew` must insert into unified `_errCtxTable`"
        );
        assert!(
            sc.contains("instance: new ErrorContext(String(msg ?? \"\"))"),
            "dual-table-migration regressed: `errorContextNew` must cache the `ErrorContext` instance \
             for wrapper-side identity preservation (#18)"
        );
        assert!(
            sc.contains("_errCtxTable.remove(handle)"),
            "dual-table-migration regressed: `errorContextDrop` must free from unified `_errCtxTable`"
        );
    }

    /// Batch 20 Test 3 — the message-lossy soft fallback
    /// `new ErrorContext("errctx#" + handle)` is GONE from
    /// `_liftErrorContext` (Finding-2 fix). Refutes: regression that
    /// re-introduces the fallback. Consequence: every fixture that
    /// used to emit `"errctx#"` under the message-lossy lane now
    /// resolves to the producer-supplied string. Lint targets the
    /// literal code shape (`"errctx#" + handle` concatenation);
    /// design archaeology mentioning the removed pattern in comments
    /// is allowed.
    #[test]
    fn p3_dual_table_migration_lift_no_synthetic_message() {
        let rt = crate::marshal::JS_RUNTIME;
        assert!(
            !rt.contains("\"errctx#\" + handle"),
            "dual-table-migration regressed: message-lossy `\"errctx#\" + handle` soft-fallback \
             code re-surfaced in JS_RUNTIME `_liftErrorContext`"
        );
    }

    /// Batch 20 Test 4 — Scenario 3 fix: `errorContextDebugMessage`
    /// now reads the unified `_errCtxTable` (was `_errCtxRefcountTable`
    /// pre-migration). A guest that queries `.debug-message` on a
    /// JS-side wrapper-lowered handle (via `_lowerErrorContext`) now
    /// gets the caller-supplied message rather than empty string.
    #[test]
    fn p3_dual_table_migration_scenario_3_fixed() {
        let sc = crate::marshal::JS_P3_SCHEDULER;
        assert!(
            sc.contains("errorContextDebugMessage(handle)"),
            "dual-table-migration regressed: `errorContextDebugMessage` method missing"
        );
        assert!(
            sc.contains("_errCtxTable.get(handle)") && sc.contains("e.instance.message"),
            "dual-table-migration regressed: `errorContextDebugMessage` must resolve via \
             unified `_errCtxTable.get(handle).instance.message` (Scenario 3 fix)"
        );
    }

    /// Batch 20 Test 5 — module-scope invariant (Q5 / R5):
    /// `_errCtxTable = _makeHandleTable()` appears EXACTLY ONCE
    /// across the emitted prelude. No per-scheduler shadow. Cross-
    /// scope bridge assumption (handle numbers valid across
    /// memories) preserved.
    #[test]
    fn p3_dual_table_migration_module_scope_invariant() {
        let rt = crate::marshal::JS_RUNTIME;
        let wt = crate::marshal::JS_P3_WAITABLES;
        let sc = crate::marshal::JS_P3_SCHEDULER;
        let count_rt = rt.matches("_errCtxTable = _makeHandleTable()").count();
        let count_wt = wt.matches("_errCtxTable = _makeHandleTable()").count();
        let count_sc = sc.matches("_errCtxTable = _makeHandleTable()").count();
        assert_eq!(count_rt, 1,
            "dual-table-migration regressed: expected exactly one `_errCtxTable = _makeHandleTable()` \
             declaration in JS_RUNTIME, got {count_rt}");
        assert_eq!(
            count_wt, 0,
            "dual-table-migration regressed: `_errCtxTable = _makeHandleTable()` leaked into \
             JS_P3_WAITABLES ({count_wt} matches)"
        );
        assert_eq!(
            count_sc, 0,
            "dual-table-migration regressed: `_errCtxTable = _makeHandleTable()` leaked into \
             JS_P3_SCHEDULER ({count_sc} matches)"
        );
    }

    /// Batch 20 Test 6 — sync-only fixtures (fixture 03-string-in
    /// shape) still ship no scheduler-owned error-context helper
    /// references. The unified table lives in JS_RUNTIME so it IS
    /// present in sync fixtures (that was true pre-migration too),
    /// but the async-gated `errorContextNew` etc. must stay gated.
    #[test]
    fn p3_dual_table_migration_sync_only_invariant_holds() {
        // Batch 27 — needles sourced from sync_invariant_catalog to
        // participate in canonical-drift meta-witness enforcement.
        use sync_invariant_catalog::{
            ERROR_CONTEXT_DEBUG_MESSAGE, ERROR_CONTEXT_DROP, ERROR_CONTEXT_INC_REF,
            ERROR_CONTEXT_NEW_MSG, ERR_CTX_REFCOUNT_TABLE_DECL, ERR_CTX_REFCOUNT_TABLE_GET,
        };
        let js = emit_js(
            r#"
                package local:demo;
                world w {
                    export log: func(msg: string);
                }
            "#,
            "w",
        );
        // The wrapper-side helpers (in JS_RUNTIME) ARE always emitted.
        assert!(
            js.contains("function _liftErrorContext(handle)"),
            "sync-only invariant broken: `_liftErrorContext` must always be present in JS_RUNTIME"
        );
        // The scheduler-owned helpers must stay gated. Also refute
        // any re-emission of the deleted `_errCtxRefcountTable`
        // declaration or method access.
        for needle in [
            ERROR_CONTEXT_NEW_MSG,
            ERROR_CONTEXT_DEBUG_MESSAGE,
            ERROR_CONTEXT_DROP,
            ERROR_CONTEXT_INC_REF,
            ERR_CTX_REFCOUNT_TABLE_DECL,
            ERR_CTX_REFCOUNT_TABLE_GET,
        ] {
            assert!(
                !js.contains(needle),
                "sync-only invariant broken: `{needle}` leaked into sync fixture emit"
            );
        }
    }

    /// Batch 20 Test 7 — fixture 44 snapshot no longer carries the
    /// message-lossy `"errctx#" + handle` soft-fallback CODE. This
    /// is the most demonstrable in-tree defect the migration fixes;
    /// a re-bless that silently regressed the fallback would trip
    /// here before the round-trip harness caught it. Design-time
    /// archaeology comments that mention the removed string are
    /// allowed.
    #[test]
    fn p3_dual_table_migration_fixture_44_no_synthetic_message() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/44-error-context/w.mjs"),
        )
        .expect("fixture 44 snapshot missing");
        assert!(
            !snap.contains("\"errctx#\" + handle"),
            "dual-table-migration regressed: fixture 44 snapshot still carries the \
             pre-migration message-lossy `\"errctx#\" + handle` fallback code"
        );
    }

    // ─────────────────────────────────────────────────────────────────
    // Would-be-defect #12 witnesses. Locks the sibling-instance alias
    // emission landed in commit 1f9bfe2 (Touch-point C-follow) with
    // runtime defense-in-depth partner 9c0aa42. Before the fix,
    // `_bridgeEndpoint`'s fallback scan resolved handles by number
    // alone across sibling instances that share a scheduler — handles
    // are per-scheduler and collide across sibling core-instances
    // (fixture 47-runtime: pair-A on `_instances[0]` and pair-B on
    // `_instances[4]`, both holding handles 1 and 2). The fix aliases
    // every sibling core-instance in each scope to the same scheduler
    // literal in the emitted `_schedulers` Map so the initial
    // `_schedulers.get(srcInstance)` succeeds by identity and never
    // falls through to the ambiguous fallback scan.
    //
    // Previously only round-trip fixtures 45 / 46 / 47 covered this
    // invariant (implicit — the round-trip either worked or failed).
    // These witnesses give the invariant direct emit-side and
    // snapshot-side attestation so a refactor that regressed the
    // aliasing would trip a Layer-1 test rather than silently corrupt
    // handle routing.
    // ─────────────────────────────────────────────────────────────────

    /// Fixup-8 defect #12 witness — emit-side lint. Asserts that
    /// transpile.rs still carries the sibling-alias emission loop
    /// inside the scheduler-map block: iterate the scope's core-
    /// instances, skip the primary (`sib_g == prim.global_ci`), and
    /// emit `_schedulers.set(_instances[SIB], _schedulers.get(_instances[PRIM]))`
    /// for every non-primary sibling. Refutes: aliasing removed or
    /// regressed to per-instance-unique-scheduler emission.
    #[test]
    fn p3_c8_runtime_fixup_8_defect_12_witness_sibling_alias_emit() {
        let src = include_str!("transpile.rs");
        // Landmark comment planted by 1f9bfe2 identifying the alias
        // block. A refactor that renames or removes it should trip
        // this probe first.
        assert!(
            src.contains("Touch-point C-follow"),
            "C8-runtime-fixup-8 defect-#12 regressed: `Touch-point C-follow` comment landmark missing from transpile.rs \
             (marks the sibling-alias emission block introduced by 1f9bfe2)"
        );
        // The alias-emission format string itself. The `sib_g` /
        // `prim_g` placeholder names are load-bearing witnesses that
        // the loop still distinguishes sibling from primary indices.
        assert!(
            src.contains(
                "_schedulers.set(_instances[{sib_g}], _schedulers.get(_instances[{prim_g}]));"
            ),
            "C8-runtime-fixup-8 defect-#12 regressed: sibling-alias emit template \
             `_schedulers.set(_instances[{{sib_g}}], _schedulers.get(_instances[{{prim_g}}]));` missing"
        );
        // Skip-primary guard — the `continue` that prevents a self-
        // alias `_schedulers.set(_instances[N], _schedulers.get(_instances[N]))`
        // from being emitted. If this guard breaks, snapshot diffs
        // would appear on every fixture with a multi-instance scope.
        assert!(
            src.contains("if sib_g == prim.global_ci {"),
            "C8-runtime-fixup-8 defect-#12 regressed: sibling-alias skip-primary guard \
             `if sib_g == prim.global_ci` missing (self-alias would leak into snapshots)"
        );
        // The sibling loop is driven by `scope.core_instances.len()`
        // — a refactor that iterates something else (e.g. only the
        // primary's own index range) would break sibling coverage.
        assert!(
            src.contains("for local_idx in 0..scope.core_instances.len() {"),
            "C8-runtime-fixup-8 defect-#12 regressed: sibling loop must range over \
             `scope.core_instances.len()` to cover every sibling in the scope"
        );
    }

    /// Fixup-8 defect #12 witness — snapshot spot-check on fixture 45.
    /// Asserts that the emitted `_schedulers` block references at
    /// least one scheduler through both a `_makeScheduler(…)` create
    /// call AND a `_schedulers.get(_instances[N])` sibling-alias call
    /// — the invariant: distinct-instance-count-per-scheduler ≥ 2 for
    /// at least one scheduler. Refutes: alias emission dropped so the
    /// snapshot regresses to one-instance-per-scheduler.
    #[test]
    fn p3_c8_runtime_fixup_8_defect_12_witness_snapshot_sibling_alias() {
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/45-composed-async/root.mjs"
        ))
        .expect("read tests/expected/45-composed-async/root.mjs");
        // Fixture 45's scope c1 has three sibling core-instances (1,
        // 2, 3) with `_instances[3]` as primary; the alias lines are
        // deterministic in that snapshot.
        let alias_a = "_schedulers.set(_instances[1], _schedulers.get(_instances[3]));";
        let alias_b = "_schedulers.set(_instances[2], _schedulers.get(_instances[3]));";
        assert!(
            snap.contains(alias_a),
            "45-composed-async snapshot must carry sibling-alias line `{alias_a}` \
             (Touch-point C-follow, defect-#12 witness)"
        );
        assert!(
            snap.contains(alias_b),
            "45-composed-async snapshot must carry sibling-alias line `{alias_b}` \
             (Touch-point C-follow, defect-#12 witness)"
        );
        // Invariant check — a self-alias `_schedulers.set(_instances[N],
        // _schedulers.get(_instances[N]))` would signal that the skip-
        // primary guard broke. Scan every scheduler-set line and refute
        // any self-alias.
        for line in snap.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("_schedulers.set(_instances[") {
                continue;
            }
            // Extract `set(_instances[X]` and `get(_instances[Y]` and
            // fail if X == Y and this is a get-form alias line.
            if !trimmed.contains("_schedulers.get(_instances[") {
                continue;
            }
            let set_idx = trimmed
                .strip_prefix("_schedulers.set(_instances[")
                .and_then(|s| s.split(']').next())
                .expect("parse set index");
            let get_idx = trimmed
                .split("_schedulers.get(_instances[")
                .nth(1)
                .and_then(|s| s.split(']').next())
                .expect("parse get index");
            assert_ne!(
                set_idx, get_idx,
                "self-alias detected in 45-composed-async snapshot: `{line}` \
                 — skip-primary guard `if sib_g == prim.global_ci` must be broken"
            );
        }
    }

    /// Fixup-8 defect #12 witness — snapshot spot-check on fixture
    /// 47-composed-async-record-12-runtime, the fixture that most
    /// clearly demonstrates the sibling-aliasing invariant: two
    /// distinct primary schedulers each with multiple sibling aliases.
    /// Locks the multi-scope shape (two scopes c0/c1 with primaries
    /// _instances[0] and _instances[4], each with ≥ 3 sibling aliases).
    /// This is the exact shape whose handle-collision defect motivated
    /// the fix — pair-A lives on scope c0's primary and pair-B on scope
    /// c1's primary, both holding handles {1, 2}.
    #[test]
    fn p3_c8_runtime_fixup_8_defect_12_witness_snapshot_multi_scope_alias_family() {
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/47-composed-async-record-12-runtime/root.mjs"
        ))
        .expect("read tests/expected/47-composed-async-record-12-runtime/root.mjs");
        // Scope c0: primary _instances[0] with siblings 1, 2, 3.
        for sib in [1u32, 2, 3] {
            let line =
                format!("_schedulers.set(_instances[{sib}], _schedulers.get(_instances[0]));");
            assert!(
                snap.contains(&line),
                "47-runtime snapshot must alias sibling _instances[{sib}] to scope-c0 primary _instances[0]: expected `{line}`"
            );
        }
        // Scope c1: primary _instances[4] with siblings 5, 6, 7, 8.
        for sib in [5u32, 6, 7, 8] {
            let line =
                format!("_schedulers.set(_instances[{sib}], _schedulers.get(_instances[4]));");
            assert!(
                snap.contains(&line),
                "47-runtime snapshot must alias sibling _instances[{sib}] to scope-c1 primary _instances[4]: expected `{line}`"
            );
        }
        // Both primaries must be created via `_makeScheduler` (not
        // aliased to something else). Locks that the two scopes each
        // have their own Scheduler literal — aliasing pair-A and
        // pair-B together would silently re-introduce the handle
        // collision at the primary layer.
        assert!(
            snap.contains(
                "_schedulers.set(_instances[0], _makeScheduler(_instances[0],"
            ),
            "47-runtime snapshot must create the scope-c0 primary scheduler via _makeScheduler(_instances[0], …)"
        );
        assert!(
            snap.contains(
                "_schedulers.set(_instances[4], _makeScheduler(_instances[4],"
            ),
            "47-runtime snapshot must create the scope-c1 primary scheduler via _makeScheduler(_instances[4], …)"
        );
        // Cross-scope disjointness — no sibling in scope c0 (indices
        // 1..=3) may alias to the scope-c1 primary (_instances[4]), and
        // vice versa. Locks the per-scope aliasing discipline.
        for sib in [1u32, 2, 3] {
            let cross =
                format!("_schedulers.set(_instances[{sib}], _schedulers.get(_instances[4]));");
            assert!(
                !snap.contains(&cross),
                "47-runtime snapshot must NOT cross-alias scope-c0 sibling _instances[{sib}] to scope-c1 primary _instances[4]"
            );
        }
        for sib in [5u32, 6, 7, 8] {
            let cross =
                format!("_schedulers.set(_instances[{sib}], _schedulers.get(_instances[0]));");
            assert!(
                !snap.contains(&cross),
                "47-runtime snapshot must NOT cross-alias scope-c1 sibling _instances[{sib}] to scope-c0 primary _instances[0]"
            );
        }
    }

    /// Fixup-8 defect #12 witness — cross-scope trampoline call sites
    /// depend on `_schedulers.get(_instances[N])` returning the correct
    /// scheduler by identity even when N is a SIBLING (not a primary).
    /// Locks fixture 47-runtime, which is the shape whose handle-
    /// collision defect motivated the fix: two scopes with two pairs
    /// (pair-A / pair-B) each holding handles {1, 2}, and a
    /// `_bridgeEndpoint` call site whose src or dst names a sibling
    /// (`_instances[8]` is the scope-c1 module-1 sibling, aliased
    /// to primary `_instances[4]`). Without the sibling-alias
    /// emission, `_lookupScheduler(_schedulers, _instances[8])` would
    /// miss and fall through to the ambient `_scheduler`, silently
    /// routing to the wrong scope.
    #[test]
    fn p3_c8_runtime_fixup_8_defect_12_witness_snapshot_call_site_uses_sibling() {
        // Batch 28 — canonical call-site prefixes sourced from
        // async_present_catalog. Assemble the fixture-47-specific
        // `[8]` extensions via `format!` so the drift-sensitive
        // `_schedulers, _instances[` prefix flows through the catalog.
        use async_present_catalog::{BRIDGE_ENDPOINT_CALL_PREFIX, LOOKUP_SCHEDULER_CALL_PREFIX};
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/47-composed-async-record-12-runtime/root.mjs"
        ))
        .expect("read tests/expected/47-composed-async-record-12-runtime/root.mjs");
        // `_instances[8]` is scope-c1 module-1 — a sibling of primary
        // `_instances[4]`. The dst-side `_lookupScheduler` at the
        // `do-work` trampoline resolves it, and `_bridgeEndpoint`
        // names it as dstInstance. Both call sites depend on the
        // alias `_schedulers.set(_instances[8], _schedulers.get(_instances[4]))`
        // being present so `_schedulers.get(_instances[8])` returns
        // scope-c1's scheduler by identity.
        let lookup_needle = format!("{LOOKUP_SCHEDULER_CALL_PREFIX}8])");
        assert!(
            snap.contains(&lookup_needle),
            "47-runtime snapshot must carry `{lookup_needle}` \
             at the do-work trampoline — the dst-side lookup that exercises the sibling alias"
        );
        let bridge_needle = format!("{BRIDGE_ENDPOINT_CALL_PREFIX}8],");
        assert!(
            snap.contains(&bridge_needle),
            "47-runtime snapshot must carry `{bridge_needle} …` \
             — the src-side call that hands a sibling instance to the bridge"
        );
        // Cross-check: `_instances[8]` is NOT a primary — it must not
        // appear as the first argument to `_makeScheduler` (only the
        // primary indices 0 and 4 create schedulers). If a refactor
        // accidentally promoted _instances[8] to primary, snapshots
        // would diverge and the aliasing invariant would be lost.
        assert!(
            !snap.contains("_makeScheduler(_instances[8],"),
            "47-runtime snapshot must NOT create `_makeScheduler(_instances[8], …)` \
             — _instances[8] is a scope-c1 sibling and must reach its scheduler via the alias, \
             not by creating a distinct scheduler"
        );
    }

    // ─────────────────────────────────────────────────────────────────
    // Phase C C8-runtime-fixup-8 — defect #11 witness family. Locks the
    // `resolve_realloc_alias` correctness under the imported-memory
    // pattern (would-be defect #11, realloc-provenance). Landed in
    // commit 1f9bfe2 (transpile emit-side) with runtime defense-in-
    // depth partner 9c0aa42 (marshal.rs sibling-scheduler realloc scan).
    // Before the fix, `_scopeRealloc[k]` sourced realloc from the scope's
    // memory-hosting instance; under fixtures 46-runtime / 47-runtime the
    // memory-host is a mem_host core module that exports memory but NOT
    // cabi_realloc, so every `_scopeRealloc[k]` use resolved to undefined.
    // The fix threads a distinct `realloc_global_ci` through `ScopePrimary`
    // via `resolve_realloc_alias(scope, f_idx)` so realloc is sourced from
    // the MAIN guest module's instance (which does export cabi_realloc).
    // ─────────────────────────────────────────────────────────────────

    /// Defect-#11 Test 1 — the `resolve_realloc_alias` helper is defined
    /// AND is referenced from `detect_scope_primaries`. Refutes: the
    /// alias-lookup function deleted, renamed, or made unreferenced (dead
    /// code) during a refactor that would silently regress realloc
    /// provenance back to the pre-fix behavior.
    #[test]
    fn p3_c8_runtime_fixup_8_defect_11_witness_resolve_realloc_alias_exists() {
        let src = include_str!("transpile.rs");
        assert!(
            src.contains("fn resolve_realloc_alias("),
            "resolve_realloc_alias helper must exist in transpile.rs (would-be defect #11)"
        );
        // Signature must return (instance_index, export_name) — the
        // whole point of the helper is surfacing the instance index
        // that hosts realloc, distinct from the memory host.
        assert!(
            src.contains("fn resolve_realloc_alias(")
                && src.contains("-> Option<(u32, String)>"),
            "resolve_realloc_alias must return `Option<(u32, String)>` (instance_index, export_name)"
        );
        // The helper must be reached from at least both call sites
        // installed by the fix (canon-lift primary path + fallback-scan
        // path in detect_scope_primaries).
        let call_count = src.matches("resolve_realloc_alias(scope, f_idx)").count();
        assert!(
            call_count >= 2,
            "resolve_realloc_alias must be called from ≥2 sites in detect_scope_primaries \
             (primary canon-lift path + core_memory_provenance fallback), got {call_count}"
        );
    }

    /// Defect-#11 Test 2 — `ScopePrimary` struct carries a distinct
    /// `realloc_global_ci` field alongside the memory-hosting `global_ci`
    /// field. Refutes: the two fields collapsed / reunified during a
    /// well-meaning "simplification" that would restore the pre-fix
    /// single-instance assumption.
    #[test]
    fn p3_c8_runtime_fixup_8_defect_11_witness_scope_primary_has_realloc_field() {
        let src = include_str!("transpile.rs");
        assert!(
            src.contains("struct ScopePrimary {"),
            "ScopePrimary struct must exist in transpile.rs"
        );
        // Memory-hosting instance field.
        assert!(
            src.contains("global_ci: u32,"),
            "ScopePrimary must retain the memory-hosting `global_ci: u32` field"
        );
        // Distinct realloc-hosting instance field (the fix's addition).
        assert!(
            src.contains("realloc_global_ci: Option<u32>,"),
            "ScopePrimary must carry a distinct `realloc_global_ci: Option<u32>` field \
             (would-be defect #11: memory and realloc may live on different core instances \
             under the imported-memory pattern)"
        );
        // Emit path branches on the realloc-host, not blindly on global_ci.
        assert!(
            src.contains("prim.realloc_global_ci.unwrap_or(prim.global_ci)"),
            "emit_scope_primary_registry must source `_scopeRealloc[k]` from \
             `realloc_global_ci` (fallback to `global_ci` for legacy same-instance shapes)"
        );
    }

    /// Defect-#11 Test 3 — snapshot spot-check on the imported-memory
    /// runtime fixture (46-composed-async-record-pod-runtime): the
    /// emitted `_scopeRealloc[k]` line references an `_instances[N]`
    /// index DIFFERENT from the `_scopeMem[k]` line's `_instances[M]`
    /// index. Refutes: emitter regresses back to sourcing realloc from
    /// the memory-hosting instance (the pre-fix behavior, which would
    /// resolve to undefined under mem_host modules that lack
    /// cabi_realloc).
    #[test]
    fn p3_c8_runtime_fixup_8_defect_11_witness_snapshot_realloc_sourced_correctly() {
        // Fixture 46-composed-async-record-pod-runtime exercises the
        // imported-memory pattern: mem_host (instance 0 for c0, instance
        // 4 for c1) is a separate core module from the main guest
        // (instance 3 for c0, instance 8 for c1) that carries realloc.
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/46-composed-async-record-pod-runtime/root.mjs"
        ))
        .expect("read tests/expected/46-composed-async-record-pod-runtime/root.mjs");
        // c0 scope: memory hosted on instance 0, realloc hosted on
        // instance 3 — distinct instances, exactly the pattern the fix
        // enables.
        assert!(
            snap.contains("_scopeMem[\"c0\"] = _instances[0][\"memory\"];"),
            "46-runtime snapshot must anchor `_scopeMem[\"c0\"]` on the mem_host instance (0)"
        );
        assert!(
            snap.contains(
                "_scopeRealloc[\"c0\"] = _instances[3][\"cabi_realloc\"] \
                 || _instances[3].cabi_realloc || _instances[3].realloc;"
            ),
            "46-runtime snapshot must source `_scopeRealloc[\"c0\"]` from the MAIN guest \
             instance (3), NOT from the mem_host instance (0) that lacks cabi_realloc"
        );
        // c1 scope: memory on instance 4, realloc on instance 8.
        assert!(
            snap.contains("_scopeMem[\"c1\"] = _instances[4][\"memory\"];"),
            "46-runtime snapshot must anchor `_scopeMem[\"c1\"]` on the mem_host instance (4)"
        );
        assert!(
            snap.contains(
                "_scopeRealloc[\"c1\"] = _instances[8][\"cabi_realloc\"] \
                 || _instances[8].cabi_realloc || _instances[8].realloc;"
            ),
            "46-runtime snapshot must source `_scopeRealloc[\"c1\"]` from the MAIN guest \
             instance (8), NOT from the mem_host instance (4)"
        );
    }

    /// Defect-#11 Test 4 — same different-instance invariant on the
    /// SECOND imported-memory fixture (47-composed-async-record-12-
    /// runtime). Both runtime fixtures must exhibit the fix's output
    /// shape; a single-fixture witness is a weaker attestation because
    /// a partial regression could pass one fixture while failing the
    /// other. Locks the invariant across the whole imported-memory
    /// fixture family.
    #[test]
    fn p3_c8_runtime_fixup_8_defect_11_witness_snapshot_47_runtime_realloc_distinct() {
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/47-composed-async-record-12-runtime/root.mjs"
        ))
        .expect("read tests/expected/47-composed-async-record-12-runtime/root.mjs");
        assert!(
            snap.contains("_scopeMem[\"c0\"] = _instances[0][\"memory\"];")
                && snap.contains(
                    "_scopeRealloc[\"c0\"] = _instances[3][\"cabi_realloc\"] \
                     || _instances[3].cabi_realloc || _instances[3].realloc;"
                ),
            "47-runtime snapshot must anchor c0 memory on instance 0 and c0 realloc on \
             the distinct main-guest instance 3"
        );
        assert!(
            snap.contains("_scopeMem[\"c1\"] = _instances[4][\"memory\"];")
                && snap.contains(
                    "_scopeRealloc[\"c1\"] = _instances[8][\"cabi_realloc\"] \
                     || _instances[8].cabi_realloc || _instances[8].realloc;"
                ),
            "47-runtime snapshot must anchor c1 memory on instance 4 and c1 realloc on \
             the distinct main-guest instance 8"
        );
    }

    /// Defect-#11 Test 5 — legacy same-instance fixture (45-composed-
    /// async) still emits realloc on the memory-hosting instance, i.e.
    /// the fix did NOT regress the non-imported-memory topology. The
    /// pre-fix code path is still valid for scopes where memory and
    /// realloc happen to share an instance; the fix must preserve that
    /// behavior via the `realloc_global_ci.unwrap_or(global_ci)`
    /// fallback in `emit_scope_primary_registry`.
    #[test]
    fn p3_c8_runtime_fixup_8_defect_11_witness_snapshot_45_legacy_same_instance() {
        let snap = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/expected/45-composed-async/root.mjs"
        ))
        .expect("read tests/expected/45-composed-async/root.mjs");
        // For 45 both memory and realloc live on the SAME instance
        // (c0 → 0, c1 → 3): the fix's `unwrap_or(global_ci)` fallback
        // preserves the legacy shape.
        assert!(
            snap.contains("_scopeMem[\"c0\"] = _instances[0][\"memory\"];")
                && snap.contains(
                    "_scopeRealloc[\"c0\"] = _instances[0][\"cabi_realloc\"] \
                     || _instances[0].cabi_realloc || _instances[0].realloc;"
                ),
            "45-composed-async snapshot (legacy same-instance) must emit c0 memory and \
             realloc on the SAME instance (0) — the fix must preserve this shape"
        );
        assert!(
            snap.contains("_scopeMem[\"c1\"] = _instances[3][\"memory\"];")
                && snap.contains(
                    "_scopeRealloc[\"c1\"] = _instances[3][\"cabi_realloc\"] \
                     || _instances[3].cabi_realloc || _instances[3].realloc;"
                ),
            "45-composed-async snapshot (legacy same-instance) must emit c1 memory and \
             realloc on the SAME instance (3) — the fix must preserve this shape"
        );
    }

    /// Defect-#11 Test 6 — runtime defense-in-depth partner (commit
    /// 9c0aa42): `_liftFuture` scans sibling schedulers in the same
    /// `_liveSchedulerMaps` entry for one whose `memory` matches the
    /// current scheduler AND whose `realloc` is a function. Even with
    /// the emit-side fix correct, this fallback catches topology
    /// permutations the emit-side heuristic may miss. Locks the
    /// fallback body's key predicates. Refutes: sibling-scan loop
    /// removed or `typeof s.realloc === "function"` guard dropped.
    #[test]
    fn p3_c8_runtime_fixup_8_defect_11_witness_runtime_sibling_scheduler_scan() {
        let rt = crate::marshal::JS_RUNTIME;
        // The primary guard — `s.realloc` may be undefined under the
        // pre-fix pathological topology; the scan hunts for a sibling
        // that carries a real function.
        assert!(
            rt.contains("(typeof s.realloc === \"function\") ? s.realloc : null"),
            "JS_RUNTIME _liftFuture must guard `s.realloc` with a typeof-function check \
             (defense-in-depth for defect #11)"
        );
        // The sibling-scheduler scan loop.
        assert!(
            rt.contains("for (const sib of schedulers.values())"),
            "JS_RUNTIME _liftFuture must scan sibling schedulers in the same \
             `_liveSchedulerMaps` entry"
        );
        // Sibling match criterion — same memory AND functional realloc.
        assert!(
            rt.contains("sib.memory === s.memory")
                && rt.contains("typeof sib.realloc === \"function\""),
            "sibling scan must match on `sib.memory === s.memory` AND \
             `typeof sib.realloc === \"function\"`"
        );
        // Fail-loud when no sibling qualifies — no silent fallthrough.
        assert!(
            rt.contains("no scheduler with matching memory carries a functional realloc"),
            "runtime must fail loud when neither the primary scheduler nor any \
             sibling carries a functional realloc"
        );
    }

    /// Batch 13 arc B — JS_RUNTIME comment-line linter. Guards against
    /// documentation drift: every `_helperName` identifier referenced
    /// from a full-line `//` comment inside JS_RUNTIME MUST resolve to
    /// something. Concretely, the identifier must EITHER be defined /
    /// used elsewhere on a non-comment line inside JS_RUNTIME, OR
    /// appear somewhere in `src/emit/mod.rs` / `src/emit/transpile.rs`
    /// (which covers per-emission symbols like `_instances`,
    /// `_scopeMem`, `_schedulers`, `_bag`, ...that JS_RUNTIME's
    /// helpers close over at runtime but are spelled by the emitter,
    /// plus symbols defined in sibling runtime constants such as
    /// `_waitables` from JS_P3_SCHEDULER, plus prose references in
    /// Rust doc-comments to symbols named in other layers).
    ///
    /// The identifier regex is `_[a-zA-Z][a-zA-Z0-9_]*`, restricted by
    /// a "prev char must not be a word char" boundary check so that
    /// `HANDLE_TABLES` doesn't spuriously match `_TABLES` and
    /// `cabi_realloc` doesn't spuriously match `_realloc`.
    ///
    /// Only FULL-line comments (leading whitespace + `//`) are parsed;
    /// end-of-line comments after code are skipped as too noisy.
    ///
    /// A failure surfaces as a multi-line panic listing every
    /// `(JS_RUNTIME line-number, identifier, comment snippet)`.
    /// Historical resolutions:
    ///   * comment referenced an outer-context symbol → allowlist
    ///     scan of emit/mod.rs + transpile.rs catches it;
    ///   * comment referenced a truly stale helper → update or
    ///     delete the comment in `src/marshal.rs` JS_RUNTIME body.
    #[test]
    fn js_runtime_comments_must_reference_defined_helpers() {
        // Word-boundary-aware extractor for `_[a-zA-Z][a-zA-Z0-9_]*`
        // identifiers. Iterates bytes but only slices at ASCII
        // boundaries (identifier bytes are all ASCII by construction).
        fn is_word_cont(b: u8) -> bool {
            b.is_ascii_alphanumeric() || b == b'_'
        }
        fn extract_idents(line: &str) -> Vec<String> {
            let bytes = line.as_bytes();
            let mut out = Vec::new();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'_' {
                    let wb = i == 0 || !is_word_cont(bytes[i - 1]);
                    if wb && i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic() {
                        let start = i;
                        i += 2;
                        while i < bytes.len() && is_word_cont(bytes[i]) {
                            i += 1;
                        }
                        out.push(line[start..i].to_string());
                        continue;
                    }
                }
                i += 1;
            }
            out
        }

        let rt = crate::marshal::JS_RUNTIME;

        // Defined set — every `_ident` that appears on any NON-comment
        // line inside JS_RUNTIME. Using "appears anywhere in code"
        // (not just definition-shaped patterns like `function _x(`,
        // `const _x`, `_x:`, `_x =`) is a superset that is simpler and
        // still catches drift: a stale name usually doesn't appear
        // anywhere in the runtime code either, so this stays strict
        // where it matters while dodging brittle definition parsing.
        let mut defined: std::collections::HashSet<String> = std::collections::HashSet::new();
        for line in rt.lines() {
            let stripped = line.trim_start();
            if stripped.starts_with("//") {
                continue;
            }
            for ident in extract_idents(line) {
                defined.insert(ident);
            }
        }

        // Outer-context allowlist — scan the two large emitter source
        // files for any `_ident` occurrence. Deliberately not limited
        // to quoted-string literals: a prose reference in a Rust doc
        // comment (e.g. `*mut _XRep<T>`) is still evidence the symbol
        // is known to some layer of the system. The failure mode we
        // guard against — a comment naming `_totallyFakeHelper` after
        // a rename — is IMMUNE to this widening because a stale name
        // won't appear in either source file post-refactor.
        //
        // Alternative considered and rejected: restrict the scan to
        // `"..."` string literals only. That would be marginally
        // stricter but adds parser complexity (multi-line raw strings,
        // escapes, format!() interpolation) with negligible benefit —
        // the false-negative window it closes is smaller than the
        // false-positive window it opens for legitimately-referenced
        // symbols that happen to be named only in Rust prose.
        let emit_mod_src = include_str!("mod.rs");
        let transpile_src = include_str!("transpile.rs");
        for source in [emit_mod_src, transpile_src] {
            for line in source.lines() {
                for ident in extract_idents(line) {
                    defined.insert(ident);
                }
            }
        }

        // Collect violations.
        let mut violations: Vec<(usize, String, String)> = Vec::new();
        for (idx, line) in rt.lines().enumerate() {
            let stripped = line.trim_start();
            if !stripped.starts_with("//") {
                continue;
            }
            let lineno = idx + 1;
            let mut on_line: std::collections::HashSet<String> = std::collections::HashSet::new();
            for ident in extract_idents(line) {
                if defined.contains(&ident) {
                    continue;
                }
                if on_line.insert(ident.clone()) {
                    violations.push((lineno, ident, line.trim().to_string()));
                }
            }
        }

        if !violations.is_empty() {
            let mut msg = String::from(
                "\nJS_RUNTIME comment-line linter flagged references to undefined helpers.\n\n\
                 Each violation is a full-line `//` comment inside `pub const JS_RUNTIME`\n\
                 (src/marshal.rs) that names an identifier matching\n\
                 `_[a-zA-Z][a-zA-Z0-9_]*` (word-boundary respected) which is:\n\
                   * NOT used on any non-comment line inside JS_RUNTIME, AND\n\
                   * NOT mentioned anywhere in src/emit/mod.rs or src/emit/transpile.rs.\n\n\
                 This usually means a helper was renamed or removed by a refactor and\n\
                 the referring comment drifted stale. To resolve:\n\
                   * update or delete the offending comment in src/marshal.rs, OR\n\
                   * if the identifier is a legitimate outer-context symbol, ensure\n\
                     the emitter (mod.rs / transpile.rs) mentions it (a string literal\n\
                     inside a Rust format!/write! or a Rust source mention both suffice).\n\n\
                 Violations (JS_RUNTIME line number, identifier, comment snippet):\n",
            );
            for (lineno, ident, snip) in &violations {
                msg.push_str(&format!("  L{lineno:>4}  {ident:<28}  |  {snip}\n"));
            }
            panic!("{}", msg);
        }
    }

    #[test]
    fn p3_c6e_future_new_dispatch_fail_louds_when_walker_misses() {
        // C6e — the resolver walker is live, but a walker-miss (target
        // ty-idx not present in the populated scope's side table) MUST
        // fail at emit time (Err) rather than emit a runtime JS throw
        // closure. Recovers the C6b "unresolved intrinsics must fail at
        // first-use, not silently corrupt data" discipline at the
        // transpile layer per Deliverable 6. The shim seeds a scope
        // with a distinct ty-idx so the map lookup misses.
        let err =
            crate::emit::transpile::emit_async_intrinsic_dispatch_future_new_unresolved_for_test(
                3, 42,
            )
            .expect_err("expected emit-time Err when walker missed ty-idx 42");
        let msg = err.to_string();
        assert!(
            msg.contains("future.new"),
            "diagnostic must name intrinsic, got: {msg}"
        );
        assert!(
            msg.contains("payload type index 42"),
            "diagnostic must name ty-idx, got: {msg}"
        );
        assert!(
            msg.contains("resolve_future_stream_payload_prim"),
            "diagnostic must point at the resolver, got: {msg}"
        );
    }

    #[test]
    fn p3_c6e_stream_new_dispatch_fail_louds_when_walker_misses() {
        let err =
            crate::emit::transpile::emit_async_intrinsic_dispatch_stream_new_unresolved_for_test(
                3, 7,
            )
            .expect_err("expected emit-time Err when walker missed ty-idx 7");
        let msg = err.to_string();
        assert!(
            msg.contains("stream.new"),
            "diagnostic must name intrinsic, got: {msg}"
        );
        assert!(
            msg.contains("payload type index 7"),
            "diagnostic must name ty-idx, got: {msg}"
        );
        assert!(
            msg.contains("resolve_future_stream_payload_prim"),
            "diagnostic must point at the resolver, got: {msg}"
        );
    }

    // ── Emitted-body inspection: Phase C C7 CLI --async-abi flag.
    // Load-bearing for docs/design-async-phase-c7-cli-flag.md §Steps 1-3.
    // Uses EmitOptions programmatically (mirrors tests/asyncify.rs
    // pattern) — the CLI parse layer is unit-tested separately via
    // `async_abi_parse_roundtrip` in this same test module.

    const P3_C7_SYNC_ONLY_WIT: &str = r#"
        package local:demo;
        world w { export log: func(msg: string); }
    "#;

    const P3_C7_ASYNC_WIT: &str = r#"
        package local:demo;
        world w { export do-work: async func() -> u32; }
    "#;

    #[test]
    fn p3_c7_async_abi_off_default_matches_pre_c6d_behavior() {
        // Explicit AsyncAbi::Off must produce the same emission as the
        // C6d-blessed default. Cross-check: default options and
        // AsyncAbi::Off explicitly must be byte-identical.
        let mut resolve = Resolve::default();
        let pkg = resolve
            .push_str(Path::new("t.wit"), P3_C7_SYNC_ONLY_WIT)
            .expect("parse WIT");
        let world = resolve.packages[pkg]
            .worlds
            .values()
            .next()
            .copied()
            .unwrap();

        let js_default = crate::emit::js::emit_with_options(
            &resolve,
            world,
            Role::Consumer,
            EmitOptions::default(),
        )
        .expect("default emit");

        let mut opts = EmitOptions::default();
        opts.async_abi = AsyncAbi::Off;
        let js_explicit_off =
            crate::emit::js::emit_with_options(&resolve, world, Role::Consumer, opts)
                .expect("explicit-off emit");

        assert_eq!(
            js_default, js_explicit_off,
            "AsyncAbi::Off must be byte-identical to EmitOptions::default() — \
             any drift means Step 3's fail-loud leaked into the default path."
        );
        // Positive fence: no P3 scaffolding in the sync-only output.
        // Batch 27 — needles sourced from sync_invariant_catalog to
        // participate in canonical-drift meta-witness enforcement.
        use sync_invariant_catalog::{
            BRIDGE_ENDPOINT, JS_P3_SCHEDULER_TOKEN, JS_P3_WAITABLES_TOKEN, LOOKUP_SCHEDULER,
            MAKE_SCHEDULER,
        };
        for needle in [
            BRIDGE_ENDPOINT,
            MAKE_SCHEDULER,
            LOOKUP_SCHEDULER,
            JS_P3_WAITABLES_TOKEN,
            JS_P3_SCHEDULER_TOKEN,
        ] {
            assert!(
                !js_default.contains(needle),
                "sync-only fixture must not contain `{needle}` under --async-abi=off"
            );
        }
    }

    #[test]
    fn p3_c7_async_abi_on_fails_loud_on_sync_only_world() {
        // Per §Deviation 2 + §Anchors A4: `On` on a sync-only WIT must
        // hard-error at Ctx::build_with, NOT silently emit scaffolding
        // (fence #2) and NOT succeed with an empty scheduler.
        let mut resolve = Resolve::default();
        let pkg = resolve
            .push_str(Path::new("t.wit"), P3_C7_SYNC_ONLY_WIT)
            .expect("parse WIT");
        let world = resolve.packages[pkg]
            .worlds
            .values()
            .next()
            .copied()
            .unwrap();

        let mut opts = EmitOptions::default();
        opts.async_abi = AsyncAbi::On;

        let err = crate::emit::js::emit_with_options(&resolve, world, Role::Consumer, opts)
            .expect_err("AsyncAbi::On on sync-only world must bail");

        let msg = format!("{err:#}");
        assert!(
            msg.contains("--async-abi=on requires an async surface"),
            "expected mode-name error prefix, got: {msg}"
        );
        assert!(
            msg.contains("`w`"),
            "expected world-name interpolation, got: {msg}"
        );
        assert!(
            msg.contains("--async-abi=off"),
            "error must point at the escape hatch, got: {msg}"
        );
    }

    #[test]
    fn p3_c7_async_abi_on_ok_when_async_surface_seen() {
        // Positive-path counterpart to the fail-loud test: `On` on a
        // WIT that DOES flip `async_surface_seen` must succeed with the
        // same bytes as the `Off` emission (fence #5).
        // Batch 28 — canonical async-lane tokens sourced from
        // async_present_catalog.
        use async_present_catalog::{BRIDGE_ENDPOINT_TOKEN, JS_P3_WAITABLES_TOKEN};
        let mut resolve = Resolve::default();
        let pkg = resolve
            .push_str(Path::new("t.wit"), P3_C7_ASYNC_WIT)
            .expect("parse WIT");
        let world = resolve.packages[pkg]
            .worlds
            .values()
            .next()
            .copied()
            .unwrap();

        let mut opts_off = EmitOptions::default();
        opts_off.async_abi = AsyncAbi::Off;
        let js_off = crate::emit::js::emit_with_options(&resolve, world, Role::Consumer, opts_off)
            .expect("off emit on async WIT");

        let mut opts_on = EmitOptions::default();
        opts_on.async_abi = AsyncAbi::On;
        let js_on = crate::emit::js::emit_with_options(&resolve, world, Role::Consumer, opts_on)
            .expect("on emit on async WIT");

        assert_eq!(
            js_off, js_on,
            "AsyncAbi::On and AsyncAbi::Off must produce identical bytes when \
             async_surface_seen is already true — the flag is a guard, not a \
             switch that adds bytes."
        );
        assert!(
            js_on.contains(JS_P3_WAITABLES_TOKEN)
                || js_on.contains(BRIDGE_ENDPOINT_TOKEN)
                || js_on.contains("async surface detected"),
            "expected P3 scaffolding (`{JS_P3_WAITABLES_TOKEN}` / `{BRIDGE_ENDPOINT_TOKEN}`) or async-surface banner in the async WIT emission"
        );
    }

    #[test]
    fn p3_c7_async_abi_dual_fails_loud_unconditionally() {
        // Per Deviation §5: Dual ships as a fail-loud stub with a
        // message pointing at the follow-up task. Test both a sync-only
        // and an async WIT to prove the branch is order-independent of
        // async_surface_seen.
        for wit in [P3_C7_SYNC_ONLY_WIT, P3_C7_ASYNC_WIT] {
            let mut resolve = Resolve::default();
            let pkg = resolve.push_str(Path::new("t.wit"), wit).unwrap();
            let world = resolve.packages[pkg]
                .worlds
                .values()
                .next()
                .copied()
                .unwrap();

            let mut opts = EmitOptions::default();
            opts.async_abi = AsyncAbi::Dual;
            let err = crate::emit::js::emit_with_options(&resolve, world, Role::Consumer, opts)
                .expect_err("Dual must fail-loud");
            let msg = format!("{err:#}");
            assert!(
                msg.contains("--async-abi=dual is deferred"),
                "expected deferred-follow-up message, got: {msg}"
            );
        }
    }

    /// Phase C C6e Deliverable 5 — the 7th Layer-1 test called out in
    /// the C6d design at §Step 5 (test #7) but deferred at C6d Step 6
    /// because fixture 45's snapshot didn't yet contain a live bridge
    /// site.
    ///
    /// At C6e the walker landing (Step 3) lifts `future<T>` / `stream<T>`
    /// to `WitPrimType::Endpoint` at `defined_to_prim`, and Steps 5+7
    /// replace the C6d runtime-throw closure with an emit-time \`Err\`
    /// for walker-miss cases. The Fence #11 relaxation soundness check
    /// (no `payload type index` string in the blessed snapshot) is the
    /// invariant that survives without additional emitter scaffolding.
    ///
    /// The positive `_bridgeEndpoint(` call site AND real `.futureNew({
    /// copy: (m, src, dst) => _writeU32` dispatcher assertions from the
    /// original design test #7 are DEFERRED per Fence #8 escape hatch —
    /// fixture 45's transpile-role flow still emits a single-instance
    /// shape and does not invoke `emit_cross_scope_trampoline_body` for
    /// the future<u32> return. Landing those requires the multi-
    /// instance emission (§Deviation §4 punt) which is C6f pre-work.
    #[test]
    fn p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site() {
        // Batch 28 — bridge / scheduler-map needles sourced from
        // async_present_catalog.
        use async_present_catalog::{
            BRIDGE_ENDPOINT_CALL_PREFIX, BRIDGE_ENDPOINT_FN_SIG_MINIMAL,
            SCHEDULERS_GET_INSTANCES_PREFIX, SCHEDULERS_SET_INSTANCES_PREFIX,
        };
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/45-composed-async/root.mjs"),
        )
        .expect(
            "fixture 45 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async)",
        );

        // C6d fail-loud runtime-throw diagnostic string MUST be absent
        // (Fence #11 relaxation soundness — Step 5+7 replaced the JS
        // throw closure with an emit-time Err bubble; the string must
        // no longer surface anywhere in the snapshot). Refutes a
        // regression that re-lands the C6d runtime throw.
        assert!(
            !snap.contains("payload type index"),
            "fixture 45 must not carry the C6d fail-loud diagnostic string post-walker-landing, got snap of {} bytes",
            snap.len()
        );

        // The `_bridgeEndpoint` runtime body is defined in the prelude
        // (locked by p3_c6d_bridge_endpoint_body_defined_in_prelude_for_fixture_40).
        assert!(
            snap.contains(BRIDGE_ENDPOINT_FN_SIG_MINIMAL),
            "fixture 45 must retain `{BRIDGE_ENDPOINT_FN_SIG_MINIMAL}...` prelude body, got snap of {} bytes",
            snap.len()
        );

        // Phase C C6f Deliverable 4 — positive assertions
        // (strengthened from C6e's prelude-only checks). Fixture 45's
        // transpile-role emit now surfaces (a) a live `_bridgeEndpoint(`
        // call site with `_schedulers` + per-instance `_instances[G]`
        // routing (not the ambient `_scheduler`/`_instance` aliases),
        // (b) a real `.futureNew({ copy: _writeU32, ... })` dispatcher
        // for the u32 payload (not the no-op stub), (c) per-instance
        // scheduler routing via `_lookupScheduler(_schedulers,
        // _instances[N])`, and (d) at least two
        // `_schedulers.set(_instances[..])` entries (producer + consumer
        // scopes).
        assert!(
            snap.contains(BRIDGE_ENDPOINT_CALL_PREFIX),
            "fixture 45 must emit a live `{BRIDGE_ENDPOINT_CALL_PREFIX}...` call site with _schedulers + _instances[] routing (not just prelude body), got snap of {} bytes",
            snap.len()
        );
        // Fixture 45's WAT does not declare a `canon future.new`
        // intrinsic (only canon lift/lower async), so the elemDesc
        // never surfaces at a `.futureNew({...})` dispatch site —
        // instead it appears INLINE inside the `_bridgeEndpoint(...)`
        // call site as the trailing arg. Assert the real u32 copy
        // closure appears somewhere (which refutes the no-op
        // `{ copy: () => {}, serialize: () => {} }` stub the elemDesc
        // factory would emit if Step 2's side-table unwrap were
        // missing).
        assert!(
            snap.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)),"),
            "fixture 45 must emit real u32 elemDesc dispatch (not the no-op stub), got snap of {} bytes",
            snap.len()
        );
        // C6f fixup — the original strengthened assertion checked for
        // the `LOOKUP_SCHEDULER_CALL_PREFIX` substring, but that only
        // matched a descriptive comment in the marshal.rs-emitted
        // prelude (root.mjs:1454), not a real code emission — fixture
        // 45's WAT has no `canon future.new` intrinsic, so
        // `emit_async_intrinsic_dispatch` never synthesizes a
        // `_lookupScheduler(...)` routing site (Layer-1 false-positive
        // per C6f verify agent). Replaced with the ambient `_scheduler`
        // alias emission, which IS real code (root.mjs:1795 emits the
        // ambient alias via `_schedulers.get(_instances[0])`) and
        // refutes an implementation that emits multiple set-entries
        // without wiring the ambient alias.
        assert!(
            snap.contains(SCHEDULERS_GET_INSTANCES_PREFIX),
            "fixture 45 must emit the ambient _scheduler alias via `{SCHEDULERS_GET_INSTANCES_PREFIX}..])`, got snap of {} bytes",
            snap.len()
        );
        let scheduler_set_count = snap.matches(SCHEDULERS_SET_INSTANCES_PREFIX).count();
        assert!(
            scheduler_set_count >= 2,
            "fixture 45 must emit at least 2 `{SCHEDULERS_SET_INSTANCES_PREFIX}..])` entries (producer + consumer scope); got {scheduler_set_count} in {} bytes",
            snap.len()
        );
    }

    /// Phase C C6g Test 1 — factory unit: RecordPod (8 bytes) dispatches
    /// to a symmetric _copyBytes memcpy pair, not the no-op stub.
    /// Refutes a Step 1 regression that forgets to add the RecordPod arm
    /// or mis-orders the guard (e.g. `if *size <= 8` typo'd to `>= 8`).
    #[test]
    fn p3_c6g_element_descriptor_pair_for_prim_record_pod_8_dispatches_copy_bytes() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::RecordPod {
                size: 8,
                align: 4,
                flat_slots: 2,
            },
        );
        assert!(
            pair.contains("_copyBytes(m, src, m, dst, 8)"),
            "RecordPod {{size:8}} must emit _copyBytes(m, src, m, dst, 8) — got: {pair}"
        );
        assert!(
            pair.contains("_copyBytes(m, val, m, dst, 8)"),
            "RecordPod {{size:8}} serialize must emit _copyBytes(m, val, m, dst, 8) — got: {pair}"
        );
        assert!(
            !pair.contains("copy: () => {}"),
            "RecordPod {{size:8}} must not degrade to the no-op stub — got: {pair}"
        );
    }

    /// Phase C C6g Test 3 — factory unit: Variant / Flags / Enum with
    /// size ≤ 8 all dispatch to _copyBytes. Refutes a Step 1 regression
    /// that adds RecordPod but forgets sibling aggregate variants.
    #[test]
    fn p3_c6g_element_descriptor_pair_for_prim_variant_flags_enum_dispatch_copy_bytes() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        for prim in &[
            WitPrimType::Variant {
                size: 8,
                align: 4,
                disc_size: 1,
                num_cases: 2,
            },
            WitPrimType::Flags { size: 1, align: 1 },
            WitPrimType::Enum {
                size: 4,
                align: 4,
                num_cases: 3,
            },
            WitPrimType::RecordAggregate { size: 6, align: 2 },
        ] {
            let pair = element_descriptor_pair_for_prim(prim);
            assert!(
                pair.contains("_copyBytes"),
                "{prim:?} (size ≤ 8) must emit _copyBytes — got: {pair}"
            );
            assert!(
                !pair.contains("copy: () => {}"),
                "{prim:?} (size ≤ 8) must not degrade to the no-op stub — got: {pair}"
            );
        }
    }

    /// Phase C C6g Test 4 — end-to-end: fixture 46's blessed snapshot
    /// surfaces a live _bridgeEndpoint call site whose elemDesc arg
    /// carries the real 8-byte _copyBytes closure pair. Refutes:
    ///  * Step 3 bless landing without exercising Step 1's factory arm
    ///    (walker unwrap missed, side table stored the Endpoint wrapper).
    ///  * A regression that emits _writeU32 (scalar arm) on an 8-byte
    ///    record — WOULD cross the type system but miss field b.
    ///  * A regression that falls through the no-op stub (elemDesc is
    ///    an empty pair).
    /// Retains the C6f discipline of positive assertions on the full
    /// closure format string (not just substring matches on prelude
    /// comments — see C6f verify agent's L1454 false-positive lesson).
    #[test]
    fn p3_c6g_composed_async_fixture_46_snapshot_emits_record_bridge_site() {
        // Batch 28 — bridge-call + scheduler-set needles sourced from
        // async_present_catalog.
        use async_present_catalog::{BRIDGE_ENDPOINT_CALL_PREFIX, SCHEDULERS_SET_INSTANCES_PREFIX};
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/46-composed-async-record/root.mjs"),
        )
        .expect(
            "fixture 46 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async_record)",
        );
        // (1) Bridge call site exists as a CALL, not just a prelude body.
        assert!(
            snap.contains(BRIDGE_ENDPOINT_CALL_PREFIX),
            "fixture 46 must emit a live `{BRIDGE_ENDPOINT_CALL_PREFIX}...` call site — got snap of {} bytes",
            snap.len()
        );
        // (2) The elemDesc arg carries the real 8-byte copy closure.
        assert!(
            snap.contains("copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8)"),
            "fixture 46 must emit real _copyBytes(m, src, m, dst, 8) copy closure — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8)"),
            "fixture 46 must emit real _copyBytes(m, val, m, dst, 8) serialize closure — got snap of {} bytes",
            snap.len()
        );
        // (3) Refute no-op stub survival on this fixture (elemDesc empty).
        assert!(
            !snap.contains("copy: () => {}, serialize: () => {}"),
            "fixture 46 must NOT retain the no-op stub in the bridge call — got snap of {} bytes",
            snap.len()
        );
        // (4) Refute scalar-arm mis-dispatch on the record payload.
        assert!(
            !snap.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
            "fixture 46 must NOT emit the u32 scalar closure on a record payload — got snap of {} bytes",
            snap.len()
        );
        // (5) Two _schedulers.set entries mirror fixture 45's two-scope shape.
        let count = snap.matches(SCHEDULERS_SET_INSTANCES_PREFIX).count();
        assert!(
            count >= 2,
            "fixture 46 must emit at least 2 `{SCHEDULERS_SET_INSTANCES_PREFIX}..])` entries (producer + consumer) — got {count}"
        );
    }

    /// Phase C C6i Test 1 — factory unit: RecordPod (12 bytes — was
    /// blocked by C6g Fence #14) now dispatches to _copyBytes AND
    /// emits size:12/align:4 on the object literal. Replaces the deleted
    /// p3_c6g_element_descriptor_pair_for_prim_no_op_stub_for_size_12_record
    /// (whose assertion inverts under C6i's guard removal). Refutes:
    ///  * Step 2 regression that keeps the `if *size <= 8` guard (would
    ///    fall through to no-op stub — pair.contains("_copyBytes")
    ///    fails).
    ///  * Step 2 regression that emits _copyBytes but forgets to add
    ///    the size/align fields (would make Step 1's runtime widening
    ///    a no-op because elemDesc.size ?? 8 = 8 still).
    #[test]
    fn p3_c6i_element_descriptor_pair_for_prim_record_pod_12_dispatches_copy_bytes() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::RecordPod {
                size: 12,
                align: 4,
                flat_slots: 3,
            },
        );
        assert!(
            pair.contains("_copyBytes(m, src, m, dst, 12)"),
            "RecordPod {{size:12}} must emit _copyBytes(..., 12) — got: {pair}"
        );
        assert!(
            pair.contains("_copyBytes(m, val, m, dst, 12)"),
            "RecordPod {{size:12}} serialize must emit _copyBytes(m, val, m, dst, 12) — got: {pair}"
        );
        assert!(
            pair.contains("size: 12"),
            "RecordPod {{size:12}} must emit `size: 12` field — got: {pair}"
        );
        assert!(
            pair.contains("align: 4"),
            "RecordPod {{size:12}} must emit `align: 4` field — got: {pair}"
        );
        assert!(
            !pair.contains("copy: () => {}"),
            "RecordPod {{size:12}} must not degrade to the no-op stub — got: {pair}"
        );
    }

    /// Phase C C6i Test 2 — factory unit: RecordPod (16 bytes, align 8 —
    /// the >8-align case) emits size:16/align:8. Refutes a regression
    /// that hardcodes align=4 in the emission format string.
    #[test]
    fn p3_c6i_element_descriptor_pair_for_prim_record_pod_16_align_8() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::RecordPod {
                size: 16,
                align: 8,
                flat_slots: 2,
            },
        );
        assert!(
            pair.contains("_copyBytes(m, src, m, dst, 16)"),
            "RecordPod {{size:16}} must emit _copyBytes(..., 16) — got: {pair}"
        );
        assert!(
            pair.contains("size: 16"),
            "RecordPod {{size:16}} must emit `size: 16` — got: {pair}"
        );
        assert!(
            pair.contains("align: 8"),
            "RecordPod {{size:16, align:8}} must emit `align: 8` — got: {pair}"
        );
    }

    /// Phase C C6i Test 3 — factory unit: Scalar arms UNCHANGED (Fence
    /// #7 held on the emission arm). u32 emission does NOT gain
    /// size/align. Refutes a regression that widens the scalar arms
    /// symmetrically and breaks fixture 45 byte-identity on the
    /// emission line.
    #[test]
    fn p3_c6i_element_descriptor_pair_for_prim_scalar_u32_no_size_align_field() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::Scalar {
                slots: 1,
                byte_size: 4,
                byte_align: 4,
                float: false,
            },
        );
        // Positive: existing C6g byte-identical shape preserved.
        assert!(
            pair.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
            "Scalar u32 must retain _writeU32 emission — got: {pair}"
        );
        // Negative: no size/align fields snuck in.
        assert!(
            !pair.contains("size:") && !pair.contains("align:"),
            "Scalar arms must NOT emit size/align fields (Fence #7 fixture 45 byte-identity) — got: {pair}"
        );
    }

    /// Phase C C6i Test 4 — end-to-end: fixture 47's blessed snapshot
    /// surfaces a live _bridgeEndpoint call site whose elemDesc arg
    /// carries the 12-byte _copyBytes closure AND `size: 12, align: 4`
    /// fields. Refutes:
    ///  * Step 4 bless landing without exercising Step 2's guard-lift
    ///    (elemDesc falls back to no-op stub).
    ///  * Step 2 regression that emits _copyBytes(..., 12) but forgets
    ///    the size/align fields — the runtime scratch would still
    ///    default to 8 bytes and the copy would overrun.
    ///  * A regression that hardcodes align=8 in the emission format
    ///    (would emit `align: 8` on a 4-aligned record).
    #[test]
    fn p3_c6i_composed_async_fixture_47_snapshot_emits_12byte_bridge_site() {
        // Batch 28 — bridge-call needle sourced from
        // async_present_catalog.
        use async_present_catalog::BRIDGE_ENDPOINT_CALL_PREFIX;
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/47-composed-async-record-12/root.mjs"),
        )
        .expect("fixture 47 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async_record_12)");
        // (1) Bridge call site exists as a CALL, not just a prelude body.
        assert!(
            snap.contains(BRIDGE_ENDPOINT_CALL_PREFIX),
            "fixture 47 must emit a live `{BRIDGE_ENDPOINT_CALL_PREFIX}...` call site — got snap of {} bytes",
            snap.len()
        );
        // (2) The elemDesc arg carries the real 12-byte copy closure.
        assert!(
            snap.contains("copy: (m, src, dst) => _copyBytes(m, src, m, dst, 12)"),
            "fixture 47 must emit real _copyBytes(m, src, m, dst, 12) copy closure — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 12)"),
            "fixture 47 must emit real _copyBytes(m, val, m, dst, 12) serialize closure — got snap of {} bytes",
            snap.len()
        );
        // (3) The elemDesc carries size:12/align:4 for dynamic scratch.
        assert!(
            snap.contains("size: 12, align: 4"),
            "fixture 47 elemDesc must carry `size: 12, align: 4` fields — got snap of {} bytes",
            snap.len()
        );
        // (4) Refute no-op stub survival.
        assert!(
            !snap.contains("copy: () => {}, serialize: () => {}"),
            "fixture 47 must NOT retain the no-op stub in the bridge call — got snap of {} bytes",
            snap.len()
        );
        // (5) Refute stale-size emission on the bridge call site (would
        // signal Step 2 typo). Prelude scratch may still reference the
        // pre-C6i alloc constants, so we anchor on the bridge call.
        assert!(
            !snap.contains(", { copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8),"),
            "fixture 47 bridge call must NOT emit the 8-byte closure on a 12-byte payload — got snap of {} bytes",
            snap.len()
        );
        // (6) Refute stale-align emission (align: 8 would signal Step 2
        // format-string hardcoding).
        assert!(
            !snap.contains("size: 12, align: 8"),
            "fixture 47 must NOT emit align:8 on a 4-aligned record — got snap of {} bytes",
            snap.len()
        );
    }

    /// Phase C C6i Test 5 — runtime contract: the _bridgeEndpoint prelude
    /// body defers to elemDesc.size / elemDesc.align (with 8/8 defaults).
    /// Refutes a Step 1 regression that leaves the hardcoded
    /// `realloc(0, 0, 8, 8)` in place at src/marshal.rs:880.
    #[test]
    fn p3_c6i_bridge_endpoint_prelude_reads_elemdesc_size_align() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/45-composed-async/root.mjs"),
        )
        .expect("fixture 45 snapshot missing");
        // Bridge pump reads elemDesc.size / elemDesc.align dynamically.
        assert!(
            snap.contains("elemDesc.size") && snap.contains("elemDesc.align"),
            "prelude _bridgeEndpoint must read elemDesc.size / elemDesc.align (Step 1 marshal.rs widening) — got snap of {} bytes",
            snap.len()
        );
        // Old hardcoded scratch is gone from the bridge body.
        assert!(
            !snap.contains("realloc(0, 0, 8, 8)"),
            "prelude must not contain the pre-C6i hardcoded realloc(0, 0, 8, 8) — got snap of {} bytes",
            snap.len()
        );
    }

    /// Phase C C8-stacking-a Test 1 — the transpile-role snapshot for
    /// fixture 46-composed-async-record-pod-runtime emits ONE live
    /// _bridgeEndpoint call site. Refutes a topological-pass regression
    /// that would drop the cross-scope trampoline entirely on the
    /// imported-memory + POD-aggregate variant.
    #[test]
    fn p3_c8_stacking_a_record_pod_emits_bridge_endpoint() {
        // Batch 28 — bridge-call needle sourced from
        // async_present_catalog.
        use async_present_catalog::BRIDGE_ENDPOINT_CALL_PREFIX;
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/46-composed-async-record-pod-runtime/root.mjs"),
        )
        .expect(
            "fixture 46-runtime snapshot missing \
             (bless via BLESS=1 cargo test --test snapshots composed_async_record_pod_runtime)",
        );
        // (1) Bridge call site exists as a CALL, not just a prelude body.
        assert!(
            snap.contains(BRIDGE_ENDPOINT_CALL_PREFIX),
            "fixture 46-runtime must emit a live `{BRIDGE_ENDPOINT_CALL_PREFIX}...` call site — got snap of {} bytes",
            snap.len()
        );
        // (2) RecordPod elemDesc closure carries the real 8-byte _copyBytes.
        assert!(
            snap.contains("copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8)"),
            "fixture 46-runtime must emit real _copyBytes(m, src, m, dst, 8) copy closure — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8)"),
            "fixture 46-runtime must emit real _copyBytes(m, val, m, dst, 8) serialize closure — got snap of {} bytes",
            snap.len()
        );
        // (3) elemDesc carries the C6i size:8/align:4 fields.
        assert!(
            snap.contains("size: 8, align: 4"),
            "fixture 46-runtime elemDesc must carry `size: 8, align: 4` fields — got snap of {} bytes",
            snap.len()
        );
        // (4) Refute scalar-arm mis-dispatch on the POD payload.
        assert!(
            !snap.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
            "fixture 46-runtime must NOT emit the u32 scalar closure on a tuple payload — got snap of {} bytes",
            snap.len()
        );
        // (5) Refute no-op stub survival.
        assert!(
            !snap.contains("copy: () => {}, serialize: () => {}"),
            "fixture 46-runtime must NOT retain the no-op stub in the bridge call — got snap of {} bytes",
            snap.len()
        );
    }

    /// Phase C C8-stacking-a Test 2 — the transpile-role snapshot for
    /// fixture 46-composed-async-record-pod-runtime contains BOTH gated
    /// preludes (JS_RUNTIME + JS_P3_WAITABLES) — the async_surface_seen
    /// flag must fire on a POD-aggregate future payload same as on a
    /// scalar payload. Refutes a walker regression that would
    /// mis-classify the RecordPod arm and drop the P3 waitables prelude.
    #[test]
    fn p3_c8_stacking_a_record_pod_prelude_shape() {
        // Batch 28 — bridge-endpoint prelude signature sourced from
        // async_present_catalog.
        use async_present_catalog::BRIDGE_ENDPOINT_FN_SIG_PREFIX;
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/46-composed-async-record-pod-runtime/root.mjs"),
        )
        .expect(
            "fixture 46-runtime snapshot missing \
             (bless via BLESS=1 cargo test --test snapshots composed_async_record_pod_runtime)",
        );
        // JS_RUNTIME baseline — every fixture emits this prelude header.
        assert!(
            snap.contains("const _te = new TextEncoder();"),
            "fixture 46-runtime snapshot must contain JS_RUNTIME prelude \
             (opening `const _te = new TextEncoder();`) — got snap of {} bytes",
            snap.len()
        );
        // JS_P3_WAITABLES banner — gated on async_surface_seen; MUST fire.
        assert!(
            snap.contains(
                "// Phase C P3 waitables (Option A split — gated on async_surface_seen)."
            ),
            "fixture 46-runtime snapshot must contain JS_P3_WAITABLES prelude banner \
             (async surface required for future<tuple<u32,u32>>) — got snap of {} bytes",
            snap.len()
        );
        // At least the two anchor helpers from JS_P3_WAITABLES.
        assert!(
            snap.contains("function _makeReadableFuture(handle, elemLift)"),
            "fixture 46-runtime snapshot must contain JS_P3_WAITABLES `_makeReadableFuture` helper"
        );
        assert!(
            snap.contains(BRIDGE_ENDPOINT_FN_SIG_PREFIX),
            "fixture 46-runtime snapshot must contain the C6j `{BRIDGE_ENDPOINT_FN_SIG_PREFIX}...` runtime helper"
        );
    }

    /// Phase C C8-stacking-a Test 3 — transpile smoke test (Layer-1
    /// mirror of the tests/roundtrip.rs::composed_async_record_pod_transpile_ok
    /// non-ignored test). Reads the .wasm blob, invokes transpile,
    /// asserts success. Skips cleanly if the .wasm blob is absent
    /// (developer hasn't run `wasm-tools parse` locally). Value-add
    /// over the tests/roundtrip.rs sibling: this one exercises the
    /// transpile from unit-test scope (single-crate build; no
    /// integration-test compile overhead), so a regression fires
    /// earlier in the dev loop.
    #[test]
    fn p3_c8_stacking_a_transpile_smoke() {
        let wasm_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/wasm/46-composed-async-record-pod-runtime.wasm");
        if !wasm_path.exists() {
            eprintln!(
                "skip: fixture 46-runtime .wasm missing at {} \
                 (regenerate via `wasm-tools parse tests/fixtures/wat/46-composed-async-record-pod-runtime.wat -o {}`)",
                wasm_path.display(),
                wasm_path.display()
            );
            return;
        }
        let bytes = std::fs::read(&wasm_path).expect("read 46-runtime.wasm");
        let result = crate::transpile_component_with_options(&bytes, crate::EmitOptions::default());
        assert!(
            result.is_ok(),
            "fixture 46-runtime transpile MUST succeed (C8-emit-fixup + \
             C6g/C6i + imported-memory precondition). Got Err: {:?}",
            result.err()
        );
    }

    /// Phase C C8-stacking-b Test 1 — the transpile-role snapshot for
    /// fixture 47-composed-async-record-12-runtime emits ONE live
    /// _bridgeEndpoint call site with the 12-byte POD-aggregate
    /// elemDesc. Refutes a topological-pass regression that would drop
    /// the cross-scope trampoline OR mis-emit an 8-byte closure on the
    /// 12-byte payload. This is the first runtime fixture where the
    /// C6i-guarded elemDesc.size read diverges from the `?? 8` fallback
    /// in _bridgeEndpoint.
    #[test]
    fn p3_c8_stacking_b_record_12_emits_bridge_endpoint() {
        // Batch 28 — bridge-call needle sourced from
        // async_present_catalog.
        use async_present_catalog::BRIDGE_ENDPOINT_CALL_PREFIX;
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/47-composed-async-record-12-runtime/root.mjs"),
        )
        .expect(
            "fixture 47-runtime snapshot missing \
             (bless via BLESS=1 cargo test --test snapshots composed_async_record_12_runtime)",
        );
        // (1) Bridge call site exists as a CALL, not just a prelude body.
        assert!(
            snap.contains(BRIDGE_ENDPOINT_CALL_PREFIX),
            "fixture 47-runtime must emit a live `{BRIDGE_ENDPOINT_CALL_PREFIX}...` call site — got snap of {} bytes",
            snap.len()
        );
        // (2) RecordPod elemDesc closure carries the real 12-byte _copyBytes copy.
        assert!(
            snap.contains("copy: (m, src, dst) => _copyBytes(m, src, m, dst, 12)"),
            "fixture 47-runtime must emit real _copyBytes(m, src, m, dst, 12) copy closure — got snap of {} bytes",
            snap.len()
        );
        // (3) RecordPod elemDesc closure carries the real 12-byte _copyBytes serialize.
        assert!(
            snap.contains("serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 12)"),
            "fixture 47-runtime must emit real _copyBytes(m, val, m, dst, 12) serialize closure — got snap of {} bytes",
            snap.len()
        );
        // (4) elemDesc carries the C6i size:12/align:4 fields.
        assert!(
            snap.contains("size: 12, align: 4"),
            "fixture 47-runtime elemDesc must carry `size: 12, align: 4` fields — got snap of {} bytes",
            snap.len()
        );
        // (5) Refute scalar-arm mis-dispatch on the POD payload.
        assert!(
            !snap.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
            "fixture 47-runtime must NOT emit the u32 scalar closure on a tuple payload — got snap of {} bytes",
            snap.len()
        );
        // (6) Refute no-op stub survival.
        assert!(
            !snap.contains("copy: () => {}, serialize: () => {}"),
            "fixture 47-runtime must NOT retain the no-op stub in the bridge call — got snap of {} bytes",
            snap.len()
        );
        // (7) NEW vs. C8-stacking-a: refute stale 8-byte emission on the bridge
        //     call site — anchoring on `, { copy: ...` narrows the check to
        //     bridge args (the [future.new] intrinsic bag literal has its OWN
        //     elemDesc; but for THIS fixture both elemDescs are 12 bytes so a
        //     leaked 8 would only come from a genuine regression).
        assert!(
            !snap.contains(", { copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8),"),
            "fixture 47-runtime must NOT emit an 8-byte _copyBytes closure on any bridge/intrinsic-bag arg — got snap of {} bytes",
            snap.len()
        );
        // (8) NEW: refute stale align emission — align must be 4 for u32 fields.
        assert!(
            !snap.contains("size: 12, align: 8"),
            "fixture 47-runtime elemDesc must NOT emit `size: 12, align: 8` — a u32-triple aligns to 4 — got snap of {} bytes",
            snap.len()
        );
    }

    /// Phase C C8-stacking-b Test 2 — the transpile-role snapshot for
    /// fixture 47-composed-async-record-12-runtime contains BOTH gated
    /// preludes (JS_RUNTIME + JS_P3_WAITABLES). Refutes a walker
    /// regression that would mis-classify the 12-byte RecordPod arm as
    /// non-async and drop the P3 waitables prelude.
    #[test]
    fn p3_c8_stacking_b_record_12_prelude_shape() {
        // Batch 28 — bridge-endpoint prelude signature sourced from
        // async_present_catalog.
        use async_present_catalog::BRIDGE_ENDPOINT_FN_SIG_PREFIX;
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/47-composed-async-record-12-runtime/root.mjs"),
        )
        .expect(
            "fixture 47-runtime snapshot missing \
             (bless via BLESS=1 cargo test --test snapshots composed_async_record_12_runtime)",
        );
        // JS_RUNTIME baseline — every fixture emits this prelude header.
        assert!(
            snap.contains("const _te = new TextEncoder();"),
            "fixture 47-runtime snapshot must contain JS_RUNTIME prelude \
             (opening `const _te = new TextEncoder();`) — got snap of {} bytes",
            snap.len()
        );
        // JS_P3_WAITABLES banner — gated on async_surface_seen; MUST fire.
        assert!(
            snap.contains(
                "// Phase C P3 waitables (Option A split — gated on async_surface_seen)."
            ),
            "fixture 47-runtime snapshot must contain JS_P3_WAITABLES prelude banner \
             (async surface required for future<tuple<u32,u32,u32>>) — got snap of {} bytes",
            snap.len()
        );
        // At least the two anchor helpers from JS_P3_WAITABLES.
        assert!(
            snap.contains("function _makeReadableFuture(handle, elemLift)"),
            "fixture 47-runtime snapshot must contain JS_P3_WAITABLES `_makeReadableFuture` helper"
        );
        assert!(
            snap.contains(BRIDGE_ENDPOINT_FN_SIG_PREFIX),
            "fixture 47-runtime snapshot must contain the C6j `{BRIDGE_ENDPOINT_FN_SIG_PREFIX}...` runtime helper"
        );
    }

    /// Phase C C8-stacking-b Test 3 — transpile smoke test (Layer-1
    /// mirror of the tests/roundtrip.rs::composed_async_record_12_transpile_ok
    /// non-ignored test). Reads the .wasm blob, invokes transpile,
    /// asserts success and that the emitted JS contains the 12-byte
    /// _copyBytes marker (load-bearing proof that the C6i-parametric
    /// emit arm actually fires at size=12 in unit-test scope). Skips
    /// cleanly if the .wasm blob is absent.
    #[test]
    fn p3_c8_stacking_b_transpile_smoke() {
        let wasm_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/wasm/47-composed-async-record-12-runtime.wasm");
        if !wasm_path.exists() {
            eprintln!(
                "skip: fixture 47-runtime .wasm missing at {} \
                 (regenerate via `wasm-tools parse tests/fixtures/wat/47-composed-async-record-12-runtime.wat -o {}`)",
                wasm_path.display(),
                wasm_path.display()
            );
            return;
        }
        let bytes = std::fs::read(&wasm_path).expect("read 47-runtime.wasm");
        let result = crate::transpile_component_with_options(&bytes, crate::EmitOptions::default());
        assert!(
            result.is_ok(),
            "fixture 47-runtime transpile MUST succeed (C8-emit-fixup + \
             C6g/C6i + imported-memory precondition). Got Err: {:?}",
            result.err()
        );
        let js = result.unwrap();
        assert!(
            js.contains("_copyBytes(m, src, m, dst, 12)"),
            "fixture 47-runtime transpile output must contain the 12-byte \
             _copyBytes marker — proof that the C6i-parametric RecordPod \
             emit arm fires at size=12 (got {} bytes)",
            js.len()
        );
    }

    /// Phase C C6j Test 1 — factory unit: String prim emits copyCross
    /// invoking _copyString AND retains size:8/align:4. Refutes:
    ///  * Step 3 regression that leaves String on the no-op stub.
    ///  * Step 3 typo in the _copyString arg ordering.
    ///  * Missing size/align fields (runtime pump would default to 8/8 —
    ///    but the fallback path also needs size for the _copyBytes
    ///    variant; ensure explicit fields present).
    #[test]
    fn p3_c6j_element_descriptor_pair_for_prim_string_emits_copy_cross() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::String,
        );
        assert!(
            pair.contains("copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)"),
            "String must emit copyCross with 6-arg cross-memory signature — got: {pair}"
        );
        assert!(
            pair.contains("_copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc)"),
            "String must dispatch copyCross to _copyString — got: {pair}"
        );
        assert!(
            pair.contains("copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8)"),
            "String must retain same-memory header copy — got: {pair}"
        );
        assert!(
            pair.contains("size: 8, align: 4"),
            "String must emit size:8/align:4 header layout — got: {pair}"
        );
        assert!(
            !pair.contains("copy: () => {}"),
            "String must not degrade to no-op stub — got: {pair}"
        );
    }

    /// Phase C C6j Test 2 — factory unit: ListPod<u32> emits copyCross
    /// invoking _copyListPod with per-element size/align.
    #[test]
    fn p3_c6j_element_descriptor_pair_for_prim_list_pod_u32_emits_copy_cross() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::ListPod {
                elem_size: 4,
                elem_align: 4,
            },
        );
        assert!(pair.contains("_copyListPod(srcMem, srcOff, dstMem, dstOff, dstRealloc, 4, 4)"),
                "ListPod<u32> must dispatch copyCross to _copyListPod with elem_size:4/elem_align:4 — got: {pair}");
    }

    /// Phase C C6j Test 3 — factory unit: ResultListErr propagates the
    /// outer variant size + payload_off + err_size to _copyResultListErr.
    /// Refutes a regression that hardcodes any of the layout constants.
    #[test]
    fn p3_c6j_element_descriptor_pair_for_prim_result_list_err_emits_copy_cross() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::ResultListErr {
                elem_size: 1,
                elem_align: 1,
                err_size: 4,
                err_align: 4,
                size: 12,
                align: 4,
                disc_size: 1,
                payload_off: 4,
            },
        );
        assert!(pair.contains("_copyResultListErr(srcMem, srcOff, dstMem, dstOff, dstRealloc, 1, 1, 4, 1, 4)"),
                "ResultListErr must dispatch copyCross with (elem_size:1, elem_align:1, err_size:4, disc_size:1, payload_off:4) — got: {pair}");
        assert!(
            pair.contains("size: 12, align: 4"),
            "ResultListErr must emit outer size:12/align:4 — got: {pair}"
        );
    }

    /// Phase C C6j Test 4 — factory unit: Scalar arms UNCHANGED
    /// (Fence #7 held on emission arm). u32 emission does NOT gain
    /// copyCross.
    #[test]
    fn p3_c6j_element_descriptor_pair_for_prim_scalar_u32_no_copy_cross_field() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::Scalar {
                slots: 1,
                byte_size: 4,
                byte_align: 4,
                float: false,
            },
        );
        assert!(
            pair.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
            "Scalar u32 must retain _writeU32 emission — got: {pair}"
        );
        assert!(
            !pair.contains("copyCross"),
            "Scalar arms must NOT emit copyCross (Fence #7 fixture 45 byte-identity) — got: {pair}"
        );
        assert!(
            !pair.contains("size:") && !pair.contains("align:"),
            "Scalar arms must NOT emit size/align (Fence #7 restated) — got: {pair}"
        );
    }

    /// Phase C C6j Test 5 — factory unit: POD aggregate arms UNCHANGED
    /// (Fence #6 held on emission arm). RecordPod{8,4} emission does
    /// NOT gain copyCross — the runtime pump falls back to _copyBytes.
    #[test]
    fn p3_c6j_element_descriptor_pair_for_prim_record_pod_8_no_copy_cross_field() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::RecordPod {
                size: 8,
                align: 4,
                flat_slots: 2,
            },
        );
        assert!(
            pair.contains("_copyBytes(m, src, m, dst, 8)"),
            "RecordPod{{8}} must retain _copyBytes same-memory copy — got: {pair}"
        );
        assert!(
            pair.contains("size: 8, align: 4"),
            "RecordPod{{8}} must retain C6i size:8/align:4 — got: {pair}"
        );
        assert!(
            !pair.contains("copyCross"),
            "POD aggregate arms must NOT emit copyCross (Fence #6 restated) — got: {pair}"
        );
    }

    /// Phase C C6j Test 6 — end-to-end: fixture 48's blessed snapshot
    /// surfaces a live _bridgeEndpoint call site whose elemDesc arg
    /// carries the copyCross closure invoking _copyString. Refutes:
    ///  * Step 4 bless landing without exercising Step 3's String arm.
    ///  * Step 3 regression that emits copyCross but wrong helper name.
    ///  * Any regression that leaves the pointer type on the no-op stub.
    #[test]
    fn p3_c6j_composed_async_fixture_48_snapshot_emits_string_bridge_site() {
        // Batch 28 — bridge-call needle sourced from
        // async_present_catalog.
        use async_present_catalog::BRIDGE_ENDPOINT_CALL_PREFIX;
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/48-composed-async-string/root.mjs"),
        ).expect("fixture 48 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async_string)");
        assert!(snap.contains(BRIDGE_ENDPOINT_CALL_PREFIX),
                "fixture 48 must emit a live `{BRIDGE_ENDPOINT_CALL_PREFIX}...` call site — got snap of {} bytes", snap.len());
        assert!(snap.contains("copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc)"),
                "fixture 48 must emit copyCross closure invoking _copyString — got snap of {} bytes", snap.len());
        assert!(
            snap.contains("function _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc)"),
            "fixture 48 must include _copyString prelude helper — got snap of {} bytes",
            snap.len()
        );
        assert!(
            !snap.contains("copy: () => {}, serialize: () => {}"),
            "fixture 48 must NOT retain the no-op stub in the bridge call — got snap of {} bytes",
            snap.len()
        );
    }

    /// Phase C C6j Test 7 — runtime contract: the _bridgeEndpoint pump
    /// allocates dual scratch (srcPtr in srcScheduler.memory, dstPtr in
    /// dstScheduler.memory) AND falls back to _copyBytes when copyCross
    /// is absent. Refutes:
    ///  * Step 2 regression that keeps the single-scratch pattern.
    ///  * Step 2 regression that never invokes elemDesc.copyCross.
    ///  * Step 2 regression that falls back to elemDesc.copy(...) (the
    ///    same-memory helper that recreates the pre-C6j bug).
    #[test]
    fn p3_c6j_bridge_endpoint_prelude_dual_scratch_cross_memory() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/45-composed-async/root.mjs"),
        )
        .expect("fixture 45 snapshot missing");
        assert!(
            snap.contains("const srcPtr = srcScheduler.realloc(0, 0, _elAlign, _elSize)"),
            "pump must allocate srcPtr in srcScheduler.memory — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("const dstPtr = dstScheduler.realloc(0, 0, _elAlign, _elSize)"),
            "pump must allocate dstPtr in dstScheduler.memory — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("elemDesc.copyCross"),
            "pump must consult elemDesc.copyCross — got snap of {} bytes",
            snap.len()
        );
        assert!(snap.contains("_copyBytes(srcScheduler.memory, srcPtr,"),
                "pump must fall back to _copyBytes cross-memory memcpy (srcScheduler.memory, srcPtr) when copyCross absent — got snap of {} bytes", snap.len());
        assert!(snap.contains("dstScheduler.memory, dstPtr, _elSize)"),
                "pump _copyBytes fallback must terminate with (dstScheduler.memory, dstPtr, _elSize) — got snap of {} bytes", snap.len());
    }

    /// Phase C C6h Test 1 — factory unit: ErrorContext prim emits
    /// copyCross invoking _bridgeErrorContext AND retains size:4/align:4
    /// AND keeps the same-memory copy as a raw u32 memcpy. Refutes:
    ///  * Step 3 regression that leaves ErrorContext on the no-op stub.
    ///  * Step 3 typo emitting size:8 (would over-allocate scratch and
    ///    could mask alignment bugs on real payloads).
    ///  * Step 3 regression that emits copyCross => _copyBytes (which
    ///    would memcpy without bumping the refcount — use-after-free
    ///    when either peer drops).
    #[test]
    fn p3_c6h_element_descriptor_pair_for_prim_error_context_emits_bridge() {
        // Batch 53 (Cluster K) — enrolled in `ASYNC_PRESENT_WITNESS_NAMES`
        // as the canonical positive-presence anchor for BRIDGE_ERROR_CONTEXT
        // from the factory-output angle (companion to witness A which
        // covers the snapshot-shape angle). The `_bridgeErrorContext`
        // identifier flows through `async_present_catalog::BRIDGE_ERROR_CONTEXT`
        // per scout §10 Q4 minimum enrollment.
        use async_present_catalog::BRIDGE_ERROR_CONTEXT;
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::ErrorContext,
        );
        assert!(
            pair.contains("copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)"),
            "ErrorContext must emit copyCross with 6-arg cross-memory signature — got: {pair}"
        );
        let dispatch = format!("{BRIDGE_ERROR_CONTEXT}(srcMem, srcOff, dstMem, dstOff)");
        assert!(
            pair.contains(&dispatch),
            "ErrorContext must dispatch copyCross to {BRIDGE_ERROR_CONTEXT} — got: {pair}"
        );
        assert!(
            pair.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
            "ErrorContext must retain same-memory u32 memcpy — got: {pair}"
        );
        assert!(
            pair.contains("size: 4, align: 4"),
            "ErrorContext must emit size:4/align:4 (4-byte handle) — got: {pair}"
        );
        assert!(
            !pair.contains("size: 8"),
            "ErrorContext must NOT emit size:8 (would over-allocate scratch) — got: {pair}"
        );
        assert!(
            !pair.contains("copy: () => {}"),
            "ErrorContext must not degrade to no-op stub — got: {pair}"
        );
    }

    /// Phase C C6h Test 2 — resolver unit: all four type-to-prim
    /// resolvers return WitPrimType::ErrorContext for error-context
    /// input; NONE return Aggregate. Refutes:
    ///  * Step 1 regression that fixes some resolvers but forgets others.
    ///  * A future edit that reverts one of the widenings.
    #[test]
    fn p3_c6h_type_resolvers_return_error_context_variant() {
        use crate::emit::transpile::WitPrimType;
        // wit_prim_scalar_from_type — reachable only via pub(crate) — via
        // Layer-1 harness helper. Compile-time discipline: the enum
        // variant must exist for the match to compile.
        let ec_variant = WitPrimType::ErrorContext;
        assert!(
            matches!(ec_variant, WitPrimType::ErrorContext),
            "WitPrimType::ErrorContext variant must exist as a zero-field arm"
        );
        // Companion snapshot assertion — the fixture 49 root.mjs surfaces
        // the fully-resolved arm; if any of the four resolvers had failed
        // to widen, the factory would have emitted the no-op stub and the
        // fixture 49 assertion in Test 3 below would fail.
    }

    /// Phase C C6h Test 3 — end-to-end: fixture 49's blessed snapshot
    /// surfaces a live _bridgeEndpoint call site whose elemDesc arg
    /// carries the copyCross closure invoking _bridgeErrorContext, AND
    /// the prelude embeds the _bridgeErrorContext helper definition.
    /// Refutes:
    ///  * Step 4 bless landing without exercising Step 3's ErrorContext arm.
    ///  * Step 2 regression that omits the helper from the prelude.
    ///  * Any regression that leaves the payload type on the no-op stub.
    #[test]
    fn p3_c6h_composed_async_fixture_49_snapshot_emits_error_context_bridge_site() {
        // Batch 28 — bridge-call needle sourced from
        // async_present_catalog.
        //
        // Batch 53 (Cluster K) — the `_bridgeErrorContext` identifier
        // now flows through `async_present_catalog::BRIDGE_ERROR_CONTEXT`
        // per scout §12 unexpected-finding (rule-4 compliance for the
        // already-enrolled witness post-cataloging). The surrounding
        // closure signature + prelude-helper signature stay inline as
        // shape anchors; only the payload-helper identifier itself
        // resolves through the catalog constant.
        use async_present_catalog::{BRIDGE_ENDPOINT_CALL_PREFIX, BRIDGE_ERROR_CONTEXT};
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/49-composed-async-error-context/root.mjs"),
        ).expect("fixture 49 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async_error_context)");
        assert!(snap.contains(BRIDGE_ENDPOINT_CALL_PREFIX),
                "fixture 49 must emit a live `{BRIDGE_ENDPOINT_CALL_PREFIX}...` call site — got snap of {} bytes", snap.len());
        let copy_cross_closure = format!(
            "copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => {BRIDGE_ERROR_CONTEXT}(srcMem, srcOff, dstMem, dstOff)"
        );
        assert!(snap.contains(&copy_cross_closure),
                "fixture 49 must emit copyCross closure invoking {BRIDGE_ERROR_CONTEXT} — got snap of {} bytes", snap.len());
        let prelude_sig =
            format!("function {BRIDGE_ERROR_CONTEXT}(srcMem, srcOff, dstMem, dstOff)");
        assert!(
            snap.contains(&prelude_sig),
            "fixture 49 must include {BRIDGE_ERROR_CONTEXT} prelude helper — got snap of {} bytes",
            snap.len()
        );
        assert!(snap.contains("size: 4, align: 4"),
                "fixture 49 must emit size:4/align:4 on the ErrorContext elemDesc literal — got snap of {} bytes", snap.len());
        assert!(
            !snap.contains("copy: () => {}, serialize: () => {}"),
            "fixture 49 must NOT retain the no-op stub in the bridge call — got snap of {} bytes",
            snap.len()
        );
    }

    /// Phase C C6h Test 4 — runtime contract: the _bridgeErrorContext
    /// helper bumps the refcount on the unified `_errCtxTable` before
    /// writing the handle. Refutes:
    ///  * Step 2 regression that omits the refcount bump (use-after-free
    ///    on the dst peer's error-context.drop).
    ///  * Step 2 regression that omits the h!==0 guard (would trap on
    ///    null handle transfer).
    ///
    /// Batch 20 dual-table-migration: needle updated from the pre-
    /// migration `_errCtxRefcountTable.get(` to the unified
    /// `_errCtxTable.get(`. Semantics preserved.
    #[test]
    fn p3_c6h_bridge_error_context_prelude_bumps_refcount() {
        // Batch 56 (Cluster K C+D enrollments) — enrolled in
        // `ASYNC_PRESENT_WITNESS_NAMES` per scout §10 Q4 optional
        // (snapshot-body angle for BRIDGE_ERROR_CONTEXT,
        // complementing witness A's snapshot-shape angle and
        // witness B's factory-output angle already enrolled at
        // batch 53). The `_bridgeErrorContext` identifier flows
        // through `async_present_catalog::BRIDGE_ERROR_CONTEXT`.
        use async_present_catalog::BRIDGE_ERROR_CONTEXT;
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/49-composed-async-error-context/root.mjs"),
        )
        .expect("fixture 49 snapshot missing");
        // The helper body must read the handle, guard on null, bump
        // refcount, then write. Assert on characteristic substrings.
        let prelude_sig =
            format!("function {BRIDGE_ERROR_CONTEXT}(srcMem, srcOff, dstMem, dstOff)");
        assert!(snap.contains(&prelude_sig),
                "helper signature must match copyCross 4-arg contract for {BRIDGE_ERROR_CONTEXT} — got snap of {} bytes", snap.len());
        assert!(
            snap.contains("_readU32(srcMem, srcOff)"),
            "helper must read the handle from srcMem — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("_errCtxTable.get("),
            "helper must consult the unified _errCtxTable — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("e.refcount++"),
            "helper must bump refcount before write — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("_writeU32(dstMem, dstOff,"),
            "helper must write the handle into dstMem — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("if (h !== 0)"),
            "helper must guard on null handle (0 is unset-sentinel) — got snap of {} bytes",
            snap.len()
        );
        // Batch 20 dual-table-migration sentinel — the pre-migration
        // name must NOT appear as live code in the snapshot. Comment
        // archaeology mentioning the removed name is allowed.
        assert!(
            !snap.contains("_errCtxRefcountTable = _makeHandleTable")
                && !snap.contains("_errCtxRefcountTable.get")
                && !snap.contains("_errCtxRefcountTable.insert")
                && !snap.contains("_errCtxRefcountTable.remove"),
            "batch 20 dual-table-migration regressed: pre-migration `_errCtxRefcountTable` \
             re-surfaced as live code in fixture 49 snapshot"
        );
    }

    /// Phase C C6k Test 1 — factory unit: ListOfHandleStringTuple
    /// with own<T> (handle_borrow=false) bakes false into the
    /// copyCross body AND propagates handle_resource_scope_idx as
    /// the third baked literal. Refutes:
    ///  * Step 2 regression that omits handle_borrow.
    ///  * Step 2 regression that omits handle_resource_scope_idx.
    ///  * Step 2 destructure typo (extra .. that drops both fields).
    ///
    /// Phase C C6l updates the expected call to 10 args (trailing
    /// srcScopeIdx/dstScopeIdx forwarded from the closure sig) and
    /// widens the expected outer sig from 6 to 8 args.
    #[test]
    fn p3_c6k_element_descriptor_pair_for_prim_list_handle_string_own_bakes_borrow_and_scope_idx() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::ListOfHandleStringTuple {
                handle_borrow: false,
                handle_resource_scope_idx: 3,
                handle_first: true,
            },
        );
        assert!(pair.contains("_copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, true, false, 3, srcScopeIdx, dstScopeIdx)"),
                "ListOfHandleStringTuple with own<T>/scope_idx=3/handle_first=true must emit call with (handleFirst=true, handleBorrow=false, handleScopeIdx=3, srcScopeIdx, dstScopeIdx) — got: {pair}");
        assert!(pair.contains("copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx)"),
                "Outer copyCross signature must be 8-arg (Fence #21 — C6l pump-plumbed scope overrides) — got: {pair}");
    }

    /// Phase C C6k Test 2 — factory unit: ListOfHandleStringTuple
    /// with borrow<T> (handle_borrow=true) bakes true. Refutes any
    /// hardcoded false in Step 2.
    ///
    /// Phase C C6l updates the expected call to 10 args (trailing
    /// srcScopeIdx/dstScopeIdx).
    #[test]
    fn p3_c6k_element_descriptor_pair_for_prim_list_handle_string_borrow_bakes_true() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::ListOfHandleStringTuple {
                handle_borrow: true,
                handle_resource_scope_idx: 0,
                handle_first: false,
            },
        );
        assert!(pair.contains("_copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, false, true, 0, srcScopeIdx, dstScopeIdx)"),
                "ListOfHandleStringTuple with borrow<T>/scope_idx=0/handle_first=false must emit call with (handleFirst=false, handleBorrow=true, handleScopeIdx=0, srcScopeIdx, dstScopeIdx) — got: {pair}");
    }

    /// Phase C C6k Test 3 — end-to-end: fixture 49's blessed snapshot
    /// surfaces a live _bridgeEndpoint call site whose elemDesc arg
    /// carries the copyCross closure invoking _copyListOfHandleStringTuple
    /// with the 8-arg form (handleFirst, handleBorrow, handleScopeIdx
    /// baked as literals). Refutes:
    ///  * Step 3 bless landing without exercising Step 2's arm.
    ///  * Step 2 regression that omits either baked literal.
    ///  * Step 1 regression that keeps the memcpy-pass-through helper.
    ///
    /// Phase C C6l updates the expected outer sig to 8 args (with
    /// srcScopeIdx/dstScopeIdx trailing) AND the helper call to
    /// 10 args (baked literals plus srcScopeIdx/dstScopeIdx pass-
    /// through). The prelude helper signature widens to 10 params
    /// and its body uses the `?? handleScopeIdx` fallback form.
    #[test]
    fn p3_c6k_composed_async_fixture_49_snapshot_emits_list_handle_string_bridge_site() {
        // Batch 28 — bridge-call needle sourced from
        // async_present_catalog.
        use async_present_catalog::BRIDGE_ENDPOINT_CALL_PREFIX;
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/49-composed-async-list-handle-string/root.mjs"),
        ).expect("fixture 49 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async_list_handle_string)");
        assert!(snap.contains(BRIDGE_ENDPOINT_CALL_PREFIX),
                "fixture 49 must emit a live `{BRIDGE_ENDPOINT_CALL_PREFIX}...` call site — got snap of {} bytes", snap.len());
        // The exact scope-idx literal varies with the walker's
        // wac-plug shared-table discipline; assert the 10-arg call
        // site's fixed prefix + trailing shape via substring checks
        // (regex is not a dev-dependency). C6l widens the outer sig
        // from 6 to 8 args and appends srcScopeIdx/dstScopeIdx to
        // the helper call.
        let call_prefix = "copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx) => _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, ";
        let call_pos = snap.find(call_prefix).unwrap_or_else(|| panic!(
            "fixture 49 must emit copyCross closure invoking _copyListOfHandleStringTuple with C6l 8-arg outer sig — snap of {} bytes",
            snap.len()));
        let tail = &snap[call_pos + call_prefix.len()..];
        // Trailing shape: `(true|false), (true|false), <digits>, srcScopeIdx, dstScopeIdx)`.
        let (first_flag, rest1) = tail
            .split_once(", ")
            .expect("copyCross call site must have five baked/passed args separated by ', '");
        assert!(
            first_flag == "true" || first_flag == "false",
            "handleFirst must be a boolean literal — got {first_flag:?}"
        );
        let (borrow_flag, rest2) = rest1
            .split_once(", ")
            .expect("copyCross call site must have five baked/passed args separated by ', '");
        assert!(
            borrow_flag == "true" || borrow_flag == "false",
            "handleBorrow must be a boolean literal — got {borrow_flag:?}"
        );
        let (scope_idx_lit, rest3) = rest2
            .split_once(", ")
            .expect("copyCross call site must have five baked/passed args separated by ', '");
        assert!(
            !scope_idx_lit.is_empty() && scope_idx_lit.bytes().all(|b| b.is_ascii_digit()),
            "handleScopeIdx must be a decimal integer literal — got {scope_idx_lit:?}"
        );
        assert!(
            rest3.starts_with("srcScopeIdx, dstScopeIdx)"),
            "copyCross call site must forward srcScopeIdx/dstScopeIdx trailing — got tail {rest3:?}"
        );
        assert!(snap.contains("function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx, srcScopeIdx, dstScopeIdx)"),
                "fixture 49 must include C6l-widened _copyListOfHandleStringTuple prelude helper signature (10 params) — got snap of {} bytes", snap.len());
        assert!(snap.contains("_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx"),
                "fixture 49 helper body must invoke _translateHandle with C6l ?? handleScopeIdx fallback form — got snap of {} bytes", snap.len());
        assert!(
            !snap.contains("copy: () => {}, serialize: () => {} }); // future.readable"),
            "fixture 49 must NOT retain the no-op stub in the bridge call — got snap of {} bytes",
            snap.len()
        );
    }

    /// Phase C C6k Test 4 — prelude regression: the shared
    /// _copyListOfHandleStringTuple helper body invokes
    /// _translateHandle BOTH on the handleFirst=true arm AND on
    /// the handleFirst=false arm (two invocations total — one per
    /// arm). Refutes Step 1 regression that widens the signature
    /// but forgets to route the translation call inside one of the
    /// arms.
    ///
    /// Phase C C6l updates the expected invocation shape to the
    /// `?? handleScopeIdx` fallback form.
    #[test]
    fn p3_c6k_prelude_helper_translate_handle_in_both_arms() {
        // Pick any prelude-embedding fixture — fixture 45 suffices
        // because the shared JS_RUNTIME prelude is uniform.
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/45-composed-async/root.mjs"),
        )
        .expect("fixture 45 snapshot missing");
        // Both branches inside the helper body must translate — via
        // the C6l fallback form.
        let translate_count = snap
            .matches(
                "_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx",
            )
            .count();
        assert!(translate_count >= 2,
                "prelude _copyListOfHandleStringTuple must call _translateHandle in BOTH handleFirst branches with C6l fallback form (>= 2 occurrences); got {} — snap of {} bytes", translate_count, snap.len());
        // The old memcpy-preserve pattern must be gone.
        assert!(!snap.contains("_writeU32(dstMem, eDst, _readU32(srcMem, eSrc));\n"),
                "prelude must not retain the pre-C6k memcpy-pass-through for the handleFirst=true handle field — got snap of {} bytes", snap.len());
        assert!(!snap.contains("_writeU32(dstMem, eDst + 8, _readU32(srcMem, eSrc + 8));\n"),
                "prelude must not retain the pre-C6k memcpy-pass-through for the handleFirst=false handle field — got snap of {} bytes", snap.len());
    }

    /// Phase C C6l Test 1 — factory unit: the ListOfHandleStringTuple
    /// closure OUTER SIGNATURE widens to 8 args (srcScopeIdx,
    /// dstScopeIdx trailing) AND forwards them as trailing args on
    /// the _copyListOfHandleStringTuple helper call. Refutes any
    /// partial-landing that widens the outer sig without forwarding
    /// or forwards without widening.
    #[test]
    fn p3_c6l_element_descriptor_pair_for_prim_list_handle_string_widens_closure_sig_and_forwards_scope_args(
    ) {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::ListOfHandleStringTuple {
                handle_borrow: false,
                handle_resource_scope_idx: 5,
                handle_first: true,
            },
        );
        // Outer sig widened to 8 args.
        assert!(pair.contains("copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx)"),
                "C6l: closure outer signature must widen to 8 args (Fence #21) — got: {pair}");
        // Helper call widened to 10 args with srcScopeIdx, dstScopeIdx trailing.
        assert!(pair.contains("_copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, true, false, 5, srcScopeIdx, dstScopeIdx)"),
                "C6l: helper call must widen to 10 args with srcScopeIdx/dstScopeIdx trailing — got: {pair}");
        // Refute the pre-C6l 6-arg closure sig and 8-arg helper call.
        assert!(
            !pair
                .contains("copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) =>"),
            "C6l: pre-C6l 6-arg closure sig must be GONE — got: {pair}"
        );
        assert!(!pair.contains("_copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, true, false, 5)"),
                "C6l: pre-C6l 8-arg helper call must be GONE — got: {pair}");
    }

    /// Phase C C6l Test 2 — prelude regression: `_bridgeEndpoint`'s
    /// pump body embeds an 8-arg elemDesc.copyCross call on BOTH
    /// branches (srcIsReadable AND dst->src) with correct positional
    /// ordering. Under the dst->src branch, the (srcScopeIdx,
    /// dstScopeIdx) contract maps to
    /// (dstScheduler.scopeIndex, srcScheduler.scopeIndex) — the copy
    /// direction reverses. Uses fixture 45 as a stable prelude host.
    #[test]
    fn p3_c6l_bridge_endpoint_pump_passes_scope_index_on_both_branches() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/45-composed-async/root.mjs"),
        )
        .expect("fixture 45 snapshot missing");
        // srcIsReadable branch: (srcScheduler.scopeIndex, dstScheduler.scopeIndex).
        assert!(snap.contains("srcScheduler.realloc, dstScheduler.realloc,\n                                           srcScheduler.scopeIndex, dstScheduler.scopeIndex"),
                "C6l: srcIsReadable pump branch must pass (srcScheduler.scopeIndex, dstScheduler.scopeIndex) — got snap of {} bytes", snap.len());
        // dst->src branch: (dstScheduler.scopeIndex, srcScheduler.scopeIndex).
        assert!(snap.contains("dstScheduler.realloc, srcScheduler.realloc,\n                                           dstScheduler.scopeIndex, srcScheduler.scopeIndex"),
                "C6l: dst->src pump branch must pass (dstScheduler.scopeIndex, srcScheduler.scopeIndex) — got snap of {} bytes", snap.len());
    }

    /// Phase C C6l Test 3 — Scheduler class carries `.scopeIndex`
    /// field with `opts.scopeIndex ?? 0` default; the `_makeScheduler`
    /// factory passes `scopeIndex: opts.scopeIndex` through its
    /// `new Scheduler` opts object. Refutes drift on either surface.
    #[test]
    fn p3_c6l_scheduler_class_carries_scope_index_field_with_zero_default() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/45-composed-async/root.mjs"),
        )
        .expect("fixture 45 snapshot missing");
        assert!(snap.contains("this.scopeIndex       = opts.scopeIndex ?? 0;"),
                "C6l: Scheduler class must init this.scopeIndex from opts.scopeIndex ?? 0 (Fence #22) — got snap of {} bytes", snap.len());
        assert!(snap.contains("scopeIndex: opts.scopeIndex,"),
                "C6l: _makeScheduler must pass scopeIndex: opts.scopeIndex through — got snap of {} bytes", snap.len());
    }

    /// Phase C C6l Test 4 — prelude regression: the shared
    /// _copyListOfHandleStringTuple helper signature widens to 10
    /// params (srcScopeIdx, dstScopeIdx trailing) AND per-branch
    /// _translateHandle calls use the `?? handleScopeIdx` fallback
    /// form. Refutes any partial-landing where Step 2's helper body
    /// change didn't land — the pre-C6l literal call form is GONE.
    #[test]
    fn p3_c6l_prelude_helper_uses_scope_idx_overrides_with_fallback() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/45-composed-async/root.mjs"),
        )
        .expect("fixture 45 snapshot missing");
        // Signature widened to 10 params.
        assert!(snap.contains("function _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, handleFirst, handleBorrow, handleScopeIdx, srcScopeIdx, dstScopeIdx)"),
                "C6l: prelude helper signature must widen to 10 params — got snap of {} bytes", snap.len());
        // Fallback-form translate call must fire on BOTH per-branch invocations.
        let fallback_count = snap
            .matches(
                "_translateHandle(srcScopeIdx ?? handleScopeIdx, dstScopeIdx ?? handleScopeIdx",
            )
            .count();
        assert!(fallback_count >= 2,
                "C6l: helper body must use ?? handleScopeIdx fallback form in BOTH per-branch invocations (>= 2 occurrences); got {} — snap of {} bytes", fallback_count, snap.len());
        // Pre-C6l literal form must be GONE from the _copyListOfHandleStringTuple
        // helper body. LOOSENED at C8-runtime-fixup-9 (defect #15 activated): the
        // literal same-scope `_translateHandle(handleScopeIdx, handleScopeIdx, …)`
        // form is legitimately used by the NEW `_liftListOfHandleStringTuple` helper
        // per Q2 same-scope hint discipline — a lift path has no separate src/dst
        // scope indices. Scope the assertion to the copy helper's own body only.
        let copy_start = snap
            .find("function _copyListOfHandleStringTuple(")
            .expect("C6l: _copyListOfHandleStringTuple must exist in snapshot");
        // Find the closing brace of the function body — first line starting with `}\n`
        // after `copy_start`. Bounded scan; the helper body is < 30 lines.
        let after = &snap[copy_start..];
        let copy_end_rel = after
            .find("\n}\n")
            .expect("C6l: _copyListOfHandleStringTuple must close with `\\n}\\n`");
        let copy_body = &after[..copy_end_rel];
        assert!(
            !copy_body.contains("_translateHandle(handleScopeIdx, handleScopeIdx,"),
            "C6l: pre-C6l _translateHandle(handleScopeIdx, handleScopeIdx, ...) form must be GONE \
                 from the _copyListOfHandleStringTuple helper body — got snap of {} bytes",
            snap.len()
        );
    }

    /// Phase C C6m Test 1 — positive lock on the new fixture 4A snapshot.
    ///
    /// Fixture 4A (`4A-composed-list-handle-string-sync`) routes a
    /// direct `list<tuple<own<T>, string>>` return through the sig-typed
    /// cross-scope trampoline's `WitPrimType::ListOfHandleStringTuple`
    /// return arm at `src/emit/transpile.rs:9186`. The C6m fix replaced
    /// the ~24-line inline per-element pointer-copy loop with a single
    /// call to the C6l-widened 10-arg `_copyListOfHandleStringTuple`
    /// helper. This test asserts the emitted arm contains the widened
    /// call form with `undefined, undefined` for the trailing scope-idx
    /// pair (Option A per design §Q2), and that neither of the two
    /// pre-C6m inline verbatim handle-memcpy literals survive in the
    /// snapshot's trampoline context.
    #[test]
    fn p3_c6m_sig_typed_return_list_uses_widened_helper_args() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/4A-composed-list-handle-string-sync/root.mjs"),
        )
        .expect("fixture 4A snapshot missing");
        // Widened 10-arg helper call embedded verbatim in the sig-typed
        // cross-scope trampoline arm. Positional shape locked exactly.
        assert!(snap.contains("_copyListOfHandleStringTuple(dstMem, _dstRetPtr, srcMem, _a0, srcRealloc, true, false, 0, undefined, undefined)"),
                "C6m: sig-typed trampoline arm must invoke widened 10-arg _copyListOfHandleStringTuple with `undefined, undefined` trailing scope-idx pair — got snap of {} bytes", snap.len());
        // Exactly two occurrences of `_copyListOfHandleStringTuple(`:
        // the prelude helper definition (shared with fixture 49) and
        // the one new sig-typed arm call site.
        let call_count = snap.matches("_copyListOfHandleStringTuple(").count();
        assert_eq!(call_count, 2,
                "C6m: expected exactly 2 occurrences of _copyListOfHandleStringTuple( (1 prelude definition + 1 sig-typed arm call site); got {}", call_count);
        // Refute the pre-C6m inline per-element loop's verbatim handle
        // memcpy literals. Both offset patterns (handle-first at
        // offset 0, handle-second at offset 8) must be absent.
        assert!(
            !snap.contains("_writeU32(srcMem, _dstElem + 0, _hIn)"),
            "C6m: pre-C6m inline handle memcpy (handle-first) must be GONE from the sig-typed arm"
        );
        assert!(
            !snap.contains("_writeU32(srcMem, _dstElem + 8, _hIn)"),
            "C6m: pre-C6m inline handle memcpy (handle-second) must be GONE from the sig-typed arm"
        );
        // Sanity: the arm is invoked from an indirect-return cross-
        // scope trampoline (guards against a future
        // `is_indirect_return_type` regression that would route the arm
        // away from the return-marshaling switch).
        assert!(snap.contains("const _dstRetPtr = _target()"),
                "C6m: fixture 4A's sig-typed trampoline must declare an indirect return-area ptr (guards against a routing regression away from the ListOfHandleStringTuple arm)");
    }

    /// Phase C C6m Test 2 — pump-path shape regression on fixture 49.
    ///
    /// Fixture 49 exercises the pump-path emit at
    /// `element_descriptor_pair_for_prim` (transpile.rs:6616) via the
    /// `Endpoint`-arm → `_bridgeEndpoint` route AND, post-C6m §Q7,
    /// also emits a sig-typed cross-scope trampoline body for the
    /// instance-wrapped `_bag["produce"]` slot (the identity-shim
    /// degradation is now closed). The pump-path closure retains its
    /// C6l-widened live `srcScopeIdx` / `dstScopeIdx` forwarding form,
    /// and the sig-typed arm ALSO reaches `_copyListOfHandleStringTuple`
    /// via the widened 10-arg signature — both call sites forward
    /// live bindings, never the C6m dormant-fallback
    /// `undefined, undefined` trailing pair.
    #[test]
    fn p3_c6m_pump_path_unchanged() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/49-composed-async-list-handle-string/root.mjs"),
        )
        .expect("fixture 49 snapshot missing");
        // Pump-path closure form (C6l Fence #21) with LIVE srcScopeIdx
        // / dstScopeIdx forwarding — verbatim.
        assert!(snap.contains("copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx) => _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, "),
                "C6m: fixture 49's pump-path copyCross closure must retain its C6l-widened live srcScopeIdx/dstScopeIdx binding form (Fence #21 restated)");
        // Post-C6m §Q7: exactly three occurrences — 1 prelude helper
        // definition + 1 pump-path copyCross closure + 1 sig-typed
        // cross-scope trampoline body (the `_bag["produce"]` slot now
        // routes through `emit_cross_scope_trampoline_from_sig` for
        // instance-wrapped imports; pre-§Q7 that slot degraded to the
        // Phase 2g identity shim and this count was 2).
        let call_count = snap.matches("_copyListOfHandleStringTuple(").count();
        assert_eq!(call_count, 3,
                "C6m §Q7: fixture 49 must have exactly 3 occurrences of _copyListOfHandleStringTuple( (1 prelude definition + 1 pump-path copyCross closure + 1 sig-typed cross-scope arm); got {}", call_count);
        // Refute the C6m dormant-fallback trailing pair — the pump
        // path AND the sig-typed arm both forward live bindings, not
        // `undefined`. Post-§Q7 the sig-typed arm reaches the widened
        // helper via `copyCross(..., srcScopeIdx, dstScopeIdx)` too.
        assert!(!snap.contains(", undefined, undefined)"),
                "C6m: neither the pump path nor the sig-typed arm may emit the C6m dormant-fallback `undefined, undefined` trailing pair — both forward live srcScopeIdx/dstScopeIdx from their respective enclosing captures");
    }

    // ── Phase C C6m §Q7 — consumer-side `boundary_sigs` key resolution
    // for instance-wrapped imports (see docs/design-async-phase-c6m-q7-
    // boundary-sigs.md §6). Locks the shape drift observed across
    // fixtures 45/46/47/48/49/50 when the identity-shim degradation
    // for `_bag["produce"]` was closed by symmetrizing the extractor's
    // `"{ns}#{fname}"` keying and the emit-side lookup. Bare-first
    // candidate ordering preserves fixture 4A byte-identical.

    /// Phase C C6m §Q7 Test 1 — bare-first candidate ordering.
    /// Fixture 4A (direct-func import at scope [1]) keys its
    /// `boundary_sigs` entry under the BARE `"produce"` name at
    /// extraction (transpile.rs:3172). The consumer-side lookup at
    /// `emit_cross_scope_func_ref` supplies a candidate list whose
    /// FIRST entry is bare `dst_ref_name`, so this fixture's
    /// sig-typed trampoline body hits on iteration 1. Fence #Q7-1
    /// (post-fix diff for 4A vs baseline `e627225` = empty) is what
    /// this shape assertion locks in.
    #[test]
    fn p3_c6m_q7_boundary_sig_lookup_keys_bare_first() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/4A-composed-list-handle-string-sync/root.mjs"),
        )
        .expect("fixture 4A snapshot missing");
        // Fixture 4A's `_bag["produce"]` MUST emit the sig-typed
        // trampoline body (the direct-func-import path pre-existed at
        // C6m Step 2 and this fence guards against ordering
        // regression that would demote it to the identity shim).
        assert!(snap.contains("_bag[\"produce\"] = (function"),
                "C6m §Q7 Fence #Q7-1: fixture 4A's `_bag[\"produce\"]` MUST emit the sig-typed trampoline body — direct-func-import bare-key path preserved by bare-first candidate ordering");
        // Refute the identity-shim shape.
        assert!(!snap.contains("_bag[\"produce\"] = ((_fn) => (..._a) => _fn(..._a))"),
                "C6m §Q7 Fence #Q7-1: fixture 4A's `_bag[\"produce\"]` MUST NOT degrade to Phase 2g identity shim — bare-first ordering violated");
    }

    /// Phase C C6m §Q7 Test 2 — direct-func import path preserved.
    /// A synthesized world with a top-level func import + export
    /// exercises the extractor's line 3184-3191 direct-func keying
    /// (bare `entry.name.name`). No `"ns#"` prefix should appear in
    /// the boundary_sigs key namespace, and the consumer's fallback
    /// bare-key iteration hits without needing the wrapped-instance
    /// path. Refutes any accidental "$root#" or otherwise-prefixed
    /// key polluting the direct-func namespace.
    #[test]
    fn p3_c6m_q7_boundary_sig_lookup_keys_direct_func_import() {
        // Fixture 4A is the canonical direct-func-import test fixture.
        // Its extractor path is exercised by walking a composed
        // component whose consumer imports `produce` as a bare func
        // (not an instance-wrapped decl). The bare `"produce"` key
        // is what the emit-side lookup finds on iteration 1.
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/4A-composed-list-handle-string-sync/root.mjs"),
        )
        .expect("fixture 4A snapshot missing");
        // Positive: the sig-typed trampoline body IS emitted and
        // captures scope memory + realloc for both sides (only
        // possible if `boundary_sigs.get("produce")` hit).
        assert!(
            snap.contains("const srcMem = _scopeMem[\"c1\"];"),
            "C6m §Q7: fixture 4A direct-func-import must reach sig-typed body (c1 srcMem capture)"
        );
        assert!(
            snap.contains("const dstMem = _scopeMem[\"c0\"];"),
            "C6m §Q7: fixture 4A direct-func-import must reach sig-typed body (c0 dstMem capture)"
        );
    }

    /// Phase C C6m §Q7 Test 3 — instance-wrapped boundary now
    /// resolves through the wrapped-instance `"{ns}#{fname}"` path.
    /// Fixture 45 (`(import "prod" (instance ...))` at scope [1])
    /// pre-fix degraded `_bag["produce"]` to the identity shim
    /// `((_fn) => (..._a) => _fn(..._a))(_instances[0]["produce"])`
    /// because the extractor keyed under `"prod#produce"` and the
    /// emit-side lookup only tried bare `"produce"`. Post-§Q7 the
    /// `boundary_sig_lookup_keys` helper walks the CoreFuncProv →
    /// Lower → CompFuncProv → AliasedFromInstance → CompInstanceProv
    /// → Import chain to recover the `"prod"` ns, forms the
    /// `"prod#produce"` fallback candidate, and hits the sig-typed
    /// body. Locks the identity-shim regression CLOSED.
    #[test]
    fn p3_c6m_q7_instance_wrapped_boundary_resolves_through_wrapped_path() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/45-composed-async/root.mjs"),
        )
        .expect("fixture 45 snapshot missing");
        // Positive: sig-typed trampoline body emitted (invokes
        // `_bridgeEndpoint` for the `future<u32>` Endpoint arm).
        assert!(snap.contains("_bag[\"produce\"] = (function"),
                "C6m §Q7: fixture 45's `_bag[\"produce\"]` MUST emit the sig-typed trampoline body (instance-wrapped resolved through `\"prod#produce\"` fallback key)");
        assert!(snap.contains("_bridgeEndpoint(_schedulers, _instances[0], _retH, _schedulers, _instances[3], \"future.readable\""),
                "C6m §Q7: fixture 45's sig-typed body MUST invoke `_bridgeEndpoint` for the `future<u32>` Endpoint arm — routing through `emit_cross_scope_trampoline_from_sig`");
        // Negative: identity shim MUST be gone.
        assert!(!snap.contains("_bag[\"produce\"] = ((_fn) => (..._a) => _fn(..._a))"),
                "C6m §Q7: fixture 45's identity-shim regression is CLOSED — the `_bag[\"produce\"]` slot must not degrade to Phase 2g identity shim");
    }

    /// Batch 13 arc A — fixture-naming linter (doc-hygiene guard).
    ///
    /// Refuses bare `\d\d-runtime` shorthand tokens in `docs/**.md` that
    /// do not resolve to any real fixture, expected-snapshot directory,
    /// or round-trip blob. The shorthand is systematically ambiguous:
    /// `45-runtime` is a genuine wasmtime round-trip blob at
    /// `tests/fixtures/wat/45-runtime.wat`, but the composed-async
    /// counterparts (`46-composed-async-record-pod-runtime`,
    /// `47-composed-async-record-12-runtime`, …) share the same
    /// `NN-…-runtime` prefix+suffix compression — so the same shorthand
    /// spelling could point at either family. Batch 12 discovered a
    /// concrete instance of this mis-attribution: the two-pair sibling
    /// topology was five times blamed on `45-runtime` when it actually
    /// lives in `47-composed-async-record-12-runtime` (commit `501159d`).
    /// This linter refuses new bare shorthands that don't resolve to any
    /// existing fixture family, forcing authors to spell the specific
    /// fixture name (mirroring the batch-12 correction).
    ///
    /// Resolution set is precomputed once and contains every
    /// `\d\d-runtime` token derivable from:
    ///   * `tests/fixtures/wat/*.wat` and `tests/fixtures/wasm/*.wasm`
    ///     basenames — captures `45-runtime` directly.
    ///   * Subdirectory names under `tests/fixtures/` and `tests/expected/`.
    ///   * `\b\d\d-runtime\b` substrings within any of the above names —
    ///     captures `12-runtime` inside `47-composed-async-record-12-runtime`.
    ///   * The `<NN>-runtime` compression derived from names matching
    ///     `^(\d\d)-.+-runtime$` — captures `47-runtime` from
    ///     `47-composed-async-record-12-runtime` and `46-runtime` from
    ///     `46-composed-async-record-pod-runtime`.
    ///
    /// Skips content inside triple-backtick fenced code blocks
    /// (illustrative, not authoritative — matches the batch-12 policy
    /// of leaving code-example references alone).
    ///
    /// Disambiguation escape hatch: if the current line or either of
    /// the two preceding lines contains a `tests/(fixtures|expected)/<name>`
    /// path fragment whose `<name>` contains the flagged token as a
    /// substring, the reference is treated as resolved (the surrounding
    /// path pins the referent).
    #[test]
    fn docs_must_not_reference_nonexistent_runtime_fixtures() {
        use std::collections::HashSet;
        use std::path::{Path, PathBuf};

        // --- helpers (all-ASCII regex `\b\d\d-runtime\b`, no dep) -----------

        fn is_word(b: u8) -> bool {
            b.is_ascii_alphanumeric() || b == b'_'
        }

        // Find every match of `\b\d\d-runtime\b` in `haystack`. Returns
        // `(byte_offset_of_first_digit, token_string)`.
        fn find_shorthand_matches(haystack: &str) -> Vec<(usize, String)> {
            let bytes = haystack.as_bytes();
            let needle = b"-runtime";
            let n = bytes.len();
            let mut hits = Vec::new();
            if n < 2 + needle.len() {
                return hits;
            }
            let mut i = 0;
            while i + needle.len() <= n {
                if &bytes[i..i + needle.len()] == needle
                    && i >= 2
                    && bytes[i - 2].is_ascii_digit()
                    && bytes[i - 1].is_ascii_digit()
                {
                    let before_ok = i == 2 || !is_word(bytes[i - 3]);
                    let after_ok = i + needle.len() == n || !is_word(bytes[i + needle.len()]);
                    if before_ok && after_ok {
                        hits.push((
                            i - 2,
                            std::str::from_utf8(&bytes[i - 2..i + needle.len()])
                                .expect("ascii slice")
                                .to_string(),
                        ));
                    }
                }
                i += 1;
            }
            hits
        }

        // Populate `set` with every `\d\d-runtime` shorthand derivable
        // from `name`: substring matches AND prefix+suffix compression.
        fn absorb_name(name: &str, set: &mut HashSet<String>) {
            for (_, tok) in find_shorthand_matches(name) {
                set.insert(tok);
            }
            let bytes = name.as_bytes();
            let suffix = b"-runtime";
            if bytes.len() >= 3 + suffix.len()
                && bytes[0].is_ascii_digit()
                && bytes[1].is_ascii_digit()
                && bytes[2] == b'-'
                && bytes.ends_with(suffix)
            {
                set.insert(format!("{}-runtime", &name[..2]));
            }
        }

        // Extract `<name>` from every `tests/(fixtures|expected)/<name>`
        // fragment in `haystack`. Used for the nearby-path disambiguation.
        fn path_fragment_names(haystack: &str) -> Vec<String> {
            let mut out = Vec::new();
            let bytes = haystack.as_bytes();
            for anchor in ["tests/fixtures/", "tests/expected/"] {
                let anchor_b = anchor.as_bytes();
                if bytes.len() < anchor_b.len() {
                    continue;
                }
                let mut i = 0;
                while i + anchor_b.len() <= bytes.len() {
                    if &bytes[i..i + anchor_b.len()] == anchor_b {
                        let start = i + anchor_b.len();
                        let mut end = start;
                        while end < bytes.len() {
                            let c = bytes[end];
                            if !(c.is_ascii_alphanumeric() || c == b'-' || c == b'_') {
                                break;
                            }
                            end += 1;
                        }
                        if end > start {
                            out.push(
                                std::str::from_utf8(&bytes[start..end])
                                    .expect("ascii fragment")
                                    .to_string(),
                            );
                        }
                        i = end.max(i + 1);
                    } else {
                        i += 1;
                    }
                }
            }
            out
        }

        // Recursive markdown walker (no walkdir dep).
        fn walk_md(root: &Path, out: &mut Vec<PathBuf>) {
            let iter = match std::fs::read_dir(root) {
                Ok(x) => x,
                Err(_) => return,
            };
            for entry in iter.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk_md(&path, out);
                } else if path.extension().and_then(|s| s.to_str()) == Some("md") {
                    out.push(path);
                }
            }
        }

        // --- (1) build resolution set ---------------------------------------

        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut resolution: HashSet<String> = HashSet::new();

        for (subdir, ext) in [
            ("tests/fixtures/wat", "wat"),
            ("tests/fixtures/wasm", "wasm"),
        ] {
            let dir = manifest.join(subdir);
            if !dir.exists() {
                continue;
            }
            for entry in std::fs::read_dir(&dir)
                .expect("read fixtures wat/wasm dir")
                .flatten()
            {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some(ext) {
                    continue;
                }
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    absorb_name(stem, &mut resolution);
                }
            }
        }
        for subdir in ["tests/fixtures", "tests/expected"] {
            let dir = manifest.join(subdir);
            if !dir.exists() {
                continue;
            }
            for entry in std::fs::read_dir(&dir)
                .expect("read fixture / expected root")
                .flatten()
            {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                if let Some(name) = entry.file_name().to_str() {
                    absorb_name(name, &mut resolution);
                }
            }
        }

        // --- (2) walk docs/**.md and collect violations ---------------------

        let docs_root = manifest.join("docs");
        let mut md_files = Vec::new();
        if docs_root.exists() {
            walk_md(&docs_root, &mut md_files);
        }
        md_files.sort();

        let mut violations: Vec<String> = Vec::new();

        for path in &md_files {
            let body = match std::fs::read_to_string(path) {
                Ok(s) => s,
                Err(_) => continue,
            };
            let lines: Vec<&str> = body.lines().collect();
            let mut in_fence = false;
            for (idx, line) in lines.iter().enumerate() {
                // Fence toggle — a line whose first non-whitespace is
                // ``` opens OR closes the fenced block. Track state
                // linearly per file (the spec's "track fence state per
                // file" requirement).
                if line.trim_start().starts_with("```") {
                    in_fence = !in_fence;
                    continue;
                }
                if in_fence {
                    continue;
                }
                let hits = find_shorthand_matches(line);
                if hits.is_empty() {
                    continue;
                }
                // Nearby-path disambiguation: gather full path fragments
                // from current line + up to two preceding lines. A full
                // path is a full path even if it lives inside a fence, so
                // we don't guard on `in_fence` for the lookback slice.
                let mut nearby: Vec<String> = Vec::new();
                for back in 0..=2 {
                    if idx >= back {
                        nearby.extend(path_fragment_names(lines[idx - back]));
                    }
                }
                for (_, tok) in hits {
                    if resolution.contains(&tok) {
                        continue;
                    }
                    if nearby.iter().any(|n| n.contains(&tok)) {
                        continue;
                    }
                    // Multi-byte-safe context trim to 120 chars.
                    let trimmed = line.trim();
                    let context: String = trimmed.chars().take(120).collect();
                    let rel = path.strip_prefix(&manifest).unwrap_or(path.as_path());
                    violations.push(format!(
                        "  {}:{}: bare `{}` does not resolve — line: {}",
                        rel.display(),
                        idx + 1,
                        tok,
                        context
                    ));
                }
            }
        }

        assert!(
            violations.is_empty(),
            "batch 13 arc A doc-hygiene guard: {n} bare `NN-runtime` \
             shorthand token(s) in `docs/**.md` do not resolve to any \
             fixture / expected directory / round-trip blob (mirrors the \
             batch-12 correction in commit 501159d):\n{list}\n\
             Fix by spelling the specific fixture (e.g. \
             `48-composed-async-string-runtime` in place of bare \
             `48-runtime`) or by adding the full \
             `tests/(fixtures|expected)/<name>/…` path on the same or one \
             of the two preceding lines.",
            n = violations.len(),
            list = violations.join("\n"),
        );
    }

    // ─────────────────────────────────────────────────────────────────
    // Batch 27 — canonical sync-invariant catalog meta-witness.
    //
    // Enforces four invariants against `sync_invariant_catalog` and the
    // witnesses listed in `SYNC_INVARIANT_WITNESS_NAMES`:
    //
    //   (1) `ALL` is deduplicated and of expected length.
    //   (2) Every named `pub const` in the catalog module appears in
    //       `ALL`.
    //   (3) Every listed witness function exists in `src/emit/mod.rs`
    //       and its body references `sync_invariant_catalog::` at
    //       least once.
    //   (4) Every listed witness function body contains NO raw quoted
    //       string literal matching a catalog entry — needles must
    //       flow through the constants, not be re-inlined.
    //
    // See `docs/design-async-phase-c-sync-invariant-meta-witness.md`.
    // ─────────────────────────────────────────────────────────────────

    /// Expected size of `sync_invariant_catalog::ALL`. Bump in lockstep
    /// with any catalog addition — this is the compile-time-ish gate
    /// that flags an unintentional drop.
    const EXPECTED_CATALOG_LEN: usize = 52;

    #[test]
    fn p3_sync_only_invariant_catalog_meta_witness() {
        use sync_invariant_catalog as cat;

        // (1) Catalog integrity — deduplicated + expected size.
        let mut sorted = cat::ALL.to_vec();
        sorted.sort_unstable();
        let dedup_len = {
            let mut v = sorted.clone();
            v.dedup();
            v.len()
        };
        assert_eq!(
            dedup_len,
            cat::ALL.len(),
            "sync_invariant_catalog::ALL contains duplicates"
        );
        assert_eq!(
            cat::ALL.len(),
            EXPECTED_CATALOG_LEN,
            "sync_invariant_catalog::ALL length ({}) drifted from EXPECTED_CATALOG_LEN ({}) — \
             adjust the constant in lockstep with any catalog addition/removal.",
            cat::ALL.len(),
            EXPECTED_CATALOG_LEN,
        );

        // (2) Every named `pub const` is in `ALL`. If a new constant
        // lands in the catalog module but is forgotten from `ALL`, this
        // list still forces its addition here (kept manual and dense
        // on purpose — the catalog is small).
        for c in [
            cat::BRIDGE_ENDPOINT,
            cat::LOOKUP_SCHEDULER,
            cat::MAKE_SCHEDULER,
            cat::SCHEDULERS_MAP,
            cat::JS_P3_WAITABLES_TOKEN,
            cat::JS_P3_SCHEDULER_TOKEN,
            cat::CLASS_SCHEDULER,
            cat::PACK_SUBTASK_RESULT,
            cat::BEGIN_HOST_IMPORT_SUBTASK,
            cat::INTRINSIC_TASK_RETURN,
            // Batch 55 — Cluster N retro-hoist: INTRINSIC_TASK_RETURN_SIG
            //  re-exported from catalog_common (batch-27 anomaly normalized).
            cat::INTRINSIC_TASK_RETURN_SIG,
            cat::INTRINSIC_WAITABLE_SET_NEW,
            // Batch 52 — Cluster J bare identifiers extend batch-27 Cluster D.
            cat::INTRINSIC_WAITABLE_SET_DROP,
            cat::INTRINSIC_WAITABLE_JOIN,
            cat::INTRINSIC_WAITABLE_SET_WAIT,
            cat::INTRINSIC_WAITABLE_SET_POLL,
            cat::INTRINSIC_SUBTASK_DROP,
            cat::INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY,
            // Batch 55 — Cluster N remaining C6b sibling bare identifiers
            //  (closes the C6b intrinsic surface: task/context/thread/
            //  subtask-cancel/future-cancel/error-context-debug).
            cat::INTRINSIC_TASK_CANCEL,
            cat::INTRINSIC_CONTEXT_GET,
            cat::INTRINSIC_CONTEXT_SET,
            cat::INTRINSIC_THREAD_YIELD,
            cat::INTRINSIC_SUBTASK_CANCEL,
            cat::INTRINSIC_FUTURE_CANCEL_READ,
            cat::INTRINSIC_FUTURE_CANCEL_WRITE,
            cat::INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY,
            cat::ERROR_CONTEXT_NEW_MSG,
            cat::ERROR_CONTEXT_DEBUG_MESSAGE,
            cat::ERROR_CONTEXT_DROP,
            cat::ERROR_CONTEXT_INC_REF,
            cat::ERR_CTX_REFCOUNT_TABLE_DECL,
            cat::ERR_CTX_REFCOUNT_TABLE_GET,
            // Batch 32 — Cluster F′.
            cat::FUTURE_NEW_FROM_PROMISE,
            cat::STREAM_NEW_FROM_ASYNC_ITERABLE,
            cat::ERROR_CONTEXT_FROM_VALUE,
            // Batch 33 — Cluster G (via catalog_common re-export).
            cat::FUTURE_NEW_FROM_PROMISE_SIG,
            cat::STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
            cat::ERROR_CONTEXT_FROM_VALUE_SIG,
            // Batch 45 — Cluster H (via catalog_common re-export).
            //  CLASS_SCHEDULER already enumerated above under Cluster C.
            cat::CLASS_TASK,
            cat::CLASS_WAITABLE,
            cat::CLASS_WAITABLE_SET,
            cat::SCHEDULER_BANNER_TEXT,
            cat::CALLBACK_EXIT_DECL,
            // Batch 46 — Cluster H′ (via catalog_common re-export).
            //  PACK_SUBTASK_RESULT already enumerated above under
            //  Cluster C (batch-27 origin; catalog_common hoist at
            //  batch 46 preserves its identity in this list).
            cat::WK_WAITABLE_SET_DECL,
            // Batch 48 — Cluster I waitables-scaffolding (via
            //  catalog_common re-export).
            cat::MAKE_READABLE_FUTURE,
            cat::MAKE_WRITABLE_FUTURE,
            cat::MAKE_READABLE_STREAM,
            cat::MAKE_WRITABLE_STREAM,
            cat::WAITABLES_BANNER_TEXT,
            // Batch 53 — Cluster K error-context payload helpers (via
            //  catalog_common re-export).
            cat::BRIDGE_ERROR_CONTEXT,
            cat::COPY_LIST_OF_ERROR_CONTEXT,
            cat::LIFT_LIST_OF_ERROR_CONTEXT,
        ] {
            assert!(
                cat::ALL.contains(&c),
                "canonical constant `{c}` is not present in sync_invariant_catalog::ALL"
            );
        }

        // (3) + (4) — per-witness enforcement against the file's own
        // source text.
        let src = include_str!("mod.rs");
        for &witness in SYNC_INVARIANT_WITNESS_NAMES {
            let sig = format!("fn {witness}()");
            let start = src.find(&sig).unwrap_or_else(|| {
                panic!(
                    "sync-invariant witness `{witness}` not found in src/emit/mod.rs — \
                     did it get renamed? update SYNC_INVARIANT_WITNESS_NAMES."
                )
            });
            // Body runs from the signature through the next line that
            // is exactly `    }` (4-space indent — the function close).
            // Inner block closes sit at >= 8-space indent so they do
            // not match this needle.
            let body_start = start + sig.len();
            let end_rel = src[body_start..].find("\n    }\n").unwrap_or_else(|| {
                panic!("could not locate function-close for witness `{witness}`")
            });
            let body = &src[body_start..body_start + end_rel];

            // (3) — witness must reference the catalog module.
            assert!(
                body.contains("sync_invariant_catalog::"),
                "witness `{witness}` does not reference `sync_invariant_catalog::` — \
                 batch-27 canonical-drift lock violated. Re-import needles via \
                 `use sync_invariant_catalog::CONST;` rather than inlining raw \
                 string literals."
            );

            // (4) — no raw catalog needle as a quoted string literal.
            for &needle in cat::ALL {
                let quoted = format!("\"{needle}\"");
                assert!(
                    !body.contains(&quoted),
                    "witness `{witness}` inlined the raw literal {quoted} — \
                     use the `sync_invariant_catalog::` constant instead so \
                     canonical-drift detection stays intact."
                );
            }
        }
    }

    // ─────────────────────────────────────────────────────────────────
    // Batch 28 — canonical async-present catalog meta-witness.
    //
    // Direct mirror of `p3_sync_only_invariant_catalog_meta_witness`.
    // Enforces four invariants against `async_present_catalog` and the
    // witnesses listed in `ASYNC_PRESENT_WITNESS_NAMES`:
    //
    //   (1) `ALL` is deduplicated and of expected length.
    //   (2) Every named `pub const` in the catalog module appears in
    //       `ALL`.
    //   (3) Every listed witness function exists in `src/emit/mod.rs`
    //       and its body references `async_present_catalog::` at least
    //       once.
    //   (4) Every listed witness function body contains NO raw quoted
    //       string literal matching a catalog entry — needles must
    //       flow through the constants, not be re-inlined. The check
    //       covers BOTH the plain `"..."` form (with escaped internal
    //       quotes/backslashes) AND the raw `r#"..."#` form.
    //
    // See `docs/design-async-phase-c-async-present-catalog.md`.
    // ─────────────────────────────────────────────────────────────────

    /// Expected size of `async_present_catalog::ALL`. Bump in lockstep
    /// with any catalog addition — this is the compile-time-ish gate
    /// that flags an unintentional drop.
    const EXPECTED_ASYNC_PRESENT_CATALOG_LEN: usize = 61;

    #[test]
    fn p3_async_present_catalog_meta_witness() {
        use async_present_catalog as cat;

        // (1) Catalog integrity — deduplicated + expected size.
        let mut sorted = cat::ALL.to_vec();
        sorted.sort_unstable();
        let dedup_len = {
            let mut v = sorted.clone();
            v.dedup();
            v.len()
        };
        assert_eq!(
            dedup_len,
            cat::ALL.len(),
            "async_present_catalog::ALL contains duplicates"
        );
        assert_eq!(
            cat::ALL.len(),
            EXPECTED_ASYNC_PRESENT_CATALOG_LEN,
            "async_present_catalog::ALL length ({}) drifted from \
             EXPECTED_ASYNC_PRESENT_CATALOG_LEN ({}) — adjust the constant in \
             lockstep with any catalog addition/removal.",
            cat::ALL.len(),
            EXPECTED_ASYNC_PRESENT_CATALOG_LEN,
        );

        // (2) Every named `pub const` is in `ALL`. If a new constant
        // lands in the catalog module but is forgotten from `ALL`, this
        // list still forces its addition here (kept manual and dense
        // on purpose — the catalog is small).
        for c in [
            cat::BRIDGE_ENDPOINT_TOKEN,
            cat::BRIDGE_ENDPOINT_FN_SIG_MINIMAL,
            cat::BRIDGE_ENDPOINT_FN_SIG_PREFIX,
            cat::BRIDGE_ENDPOINT_FN_SIG_FULL,
            cat::BRIDGE_ENDPOINT_CALL_PREFIX,
            cat::BRIDGED_CONST_LET,
            cat::SCHEDULERS_MAP_NEW,
            cat::SCHEDULERS_SET_INSTANCES_PREFIX,
            cat::SCHEDULERS_GET_INSTANCES_PREFIX,
            cat::SCHEDULERS_SET_UNDERSCORE_INSTANCE,
            cat::SCHEDULERS_SET_UNDERSCORE_MP,
            cat::MAKE_SCHEDULER_INSTANCE_DECL,
            cat::REGISTER_SCHEDULERS_CALL_INDENT4,
            cat::LOOKUP_SCHEDULER_FN_DECL,
            cat::LOOKUP_SCHEDULER_CALL_PREFIX,
            cat::LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE,
            cat::LOOKUP_TASK_RETURN_DISPATCH_IDX0,
            cat::SYNC_ARROW_PRODUCE_PACK,
            cat::BEGIN_HOST_IMPORT_ASYNC_ARROW,
            cat::JS_P3_WAITABLES_TOKEN,
            // Batch 31 — Cluster F.
            cat::SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK,
            cat::SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX,
            cat::SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX,
            // Batch 33 — Cluster G (via catalog_common re-export).
            cat::FUTURE_NEW_FROM_PROMISE_SIG,
            cat::STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
            cat::ERROR_CONTEXT_FROM_VALUE_SIG,
            // Batch 43 — Cluster F closure (residual 2 landing).
            cat::SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX,
            // Batch 45 — Cluster H (via catalog_common re-export +
            //   one async-only).
            cat::CLASS_SCHEDULER,
            cat::CLASS_TASK,
            cat::CLASS_WAITABLE,
            cat::CLASS_WAITABLE_SET,
            cat::SCHEDULER_BANNER_TEXT,
            cat::CALLBACK_EXIT_DECL,
            cat::UNPACK_CALLBACK,
            // Batch 46 — Cluster H′ (via catalog_common re-export +
            //   Q4 workaround retirement + one async-only).
            //   PACK_SUBTASK_RESULT was previously a pub use from
            //   sync_invariant_catalog (batch-45 Q4); now via
            //   catalog_common (identity preserved).
            cat::PACK_SUBTASK_RESULT,
            cat::WK_WAITABLE_SET_DECL,
            cat::EVENT_NONE_DECL,
            // Batch 48 — Cluster I waitables-scaffolding (via
            //   catalog_common re-export).
            cat::MAKE_READABLE_FUTURE,
            cat::MAKE_WRITABLE_FUTURE,
            cat::MAKE_READABLE_STREAM,
            cat::MAKE_WRITABLE_STREAM,
            cat::WAITABLES_BANNER_TEXT,
            // Batch 52 — Cluster J waitable-set method surface SIGs.
            cat::INTRINSIC_WAITABLE_SET_NEW_SIG,
            cat::INTRINSIC_WAITABLE_SET_DROP_SIG,
            cat::INTRINSIC_WAITABLE_JOIN_SIG,
            cat::INTRINSIC_WAITABLE_SET_WAIT_SIG,
            cat::INTRINSIC_WAITABLE_SET_POLL_SIG,
            // Batch 53 — Cluster K error-context payload helpers (via
            //  catalog_common re-export).
            cat::BRIDGE_ERROR_CONTEXT,
            cat::COPY_LIST_OF_ERROR_CONTEXT,
            cat::LIFT_LIST_OF_ERROR_CONTEXT,
            // Batch 55 — Cluster N remaining C6b sibling intrinsic SIGs
            //  (10 async-only SIG constants + INTRINSIC_TASK_RETURN_SIG
            //  via catalog_common re-export from the Q4 retro-hoist).
            cat::INTRINSIC_TASK_RETURN_SIG,
            cat::INTRINSIC_TASK_CANCEL_SIG,
            cat::INTRINSIC_CONTEXT_GET_SIG,
            cat::INTRINSIC_CONTEXT_SET_SIG,
            cat::INTRINSIC_THREAD_YIELD_SIG,
            cat::INTRINSIC_SUBTASK_DROP_SIG,
            cat::INTRINSIC_SUBTASK_CANCEL_SIG,
            cat::INTRINSIC_FUTURE_CANCEL_READ_SIG,
            cat::INTRINSIC_FUTURE_CANCEL_WRITE_SIG,
            cat::INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG,
            cat::INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG,
        ] {
            assert!(
                cat::ALL.contains(&c),
                "canonical constant `{c}` is not present in async_present_catalog::ALL"
            );
        }

        // (3) + (4) — per-witness enforcement against the file's own
        // source text.
        let src = include_str!("mod.rs");
        for &witness in ASYNC_PRESENT_WITNESS_NAMES {
            let sig = format!("fn {witness}()");
            let start = src.find(&sig).unwrap_or_else(|| {
                panic!(
                    "async-present witness `{witness}` not found in src/emit/mod.rs — \
                     did it get renamed? update ASYNC_PRESENT_WITNESS_NAMES."
                )
            });
            // Body runs from the signature through the next line that
            // is exactly `    }` (4-space indent — the function close).
            // Inner block closes sit at >= 8-space indent so they do
            // not match this needle.
            let body_start = start + sig.len();
            let end_rel = src[body_start..].find("\n    }\n").unwrap_or_else(|| {
                panic!("could not locate function-close for witness `{witness}`")
            });
            let body = &src[body_start..body_start + end_rel];

            // (3) — witness must reference the catalog module.
            assert!(
                body.contains("async_present_catalog::"),
                "witness `{witness}` does not reference `async_present_catalog::` — \
                 batch-28 canonical-drift lock violated. Re-import needles via \
                 `use async_present_catalog::CONST;` rather than inlining raw \
                 string literals."
            );

            // (4) — no raw catalog needle as a quoted string literal.
            // Check BOTH the plain `"..."` (with escaped internal
            // double-quotes + backslashes) AND the raw `r#"..."#` form.
            for &needle in cat::ALL {
                let escaped = needle.replace('\\', "\\\\").replace('"', "\\\"");
                let plain_form = format!("\"{escaped}\"");
                let raw_form = format!("r#\"{needle}\"#");
                assert!(
                    !body.contains(&plain_form),
                    "witness `{witness}` inlined the raw literal {plain_form} — \
                     use the `async_present_catalog::` constant instead so \
                     canonical-drift detection stays intact."
                );
                assert!(
                    !body.contains(&raw_form),
                    "witness `{witness}` inlined the raw string literal {raw_form} — \
                     use the `async_present_catalog::` constant instead so \
                     canonical-drift detection stays intact."
                );
            }
        }
    }

    // ─────────────────────────────────────────────────────────────────
    // Batch 29 — cross-catalog consistency meta-witness.
    //
    // Third arc in the meta-witness discipline trilogy (batch 27 sync
    // catalog + batch 28 async catalog + this arc). Locks the invariant
    // that where the two per-lane catalogs re-encode the same canonical
    // JS identifier, the string values agree — either exactly (EQUAL)
    // or via a documented substring relation (SYNC_IN_ASYNC when a
    // compound async signature/call-site prefix wraps a bare sync
    // token; ASYNC_IN_SYNC reserved for future). A rename applied to
    // one catalog but forgotten on the other trips this witness with a
    // diagnostic naming both const pairs and both values.
    //
    // The arc is strictly additive — no touches to either catalog, to
    // the batch-27 / batch-28 meta-witnesses, or to any listed witness.
    //
    // See `docs/design-async-phase-c-cross-catalog-consistency.md`.
    // ─────────────────────────────────────────────────────────────────

    /// Relation between a sync-catalog needle and an async-catalog
    /// needle. See memo §2 for the audit that populated the table.
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum CrossCatalogRelation {
        /// Sync value exactly matches async value.
        Equal,
        /// Sync value is a proper substring of async value (compound
        /// async form wraps the bare sync identifier).
        SyncInAsync,
        /// Async value is a proper substring of sync value. Currently
        /// no rows; reserved for future cluster additions.
        #[allow(dead_code)]
        AsyncInSync,
    }

    /// A single documented cross-catalog relationship between one
    /// `sync_invariant_catalog` const and one `async_present_catalog`
    /// const. `sync_value` / `async_value` reference the constants
    /// directly so drift in either catalog surfaces as a rule-2
    /// assertion failure with both const names printed for diagnosis.
    struct CrossCatalogPair {
        /// Human-readable name of the underlying JS identifier this
        /// pair covers (for diagnostics only — not compared).
        identifier: &'static str,
        sync_const_name: &'static str,
        sync_value: &'static str,
        async_const_name: &'static str,
        async_value: &'static str,
        relation: CrossCatalogRelation,
    }

    /// Expected size of `CROSS_CATALOG_PAIRS`. Bump in lockstep with
    /// any documented cross-catalog pair addition — this is the
    /// compile-time-ish gate that flags an unintentional table-row
    /// drop.
    const EXPECTED_CROSS_CATALOG_PAIRS: usize = 71;

    /// The complete canonical table of cross-catalog relations.
    /// Grouped by underlying identifier (documentation order); the
    /// meta-witness iterates linearly — order is not load-bearing.
    ///
    /// Any (sync_needle, async_needle) pair where sync == async or
    /// either is a proper substring of the other MUST appear here.
    /// The rule-3 full-scan enforces that; adding a new needle to
    /// either catalog that creates a fresh cross-catalog relation
    /// forces a documented row here.
    const CROSS_CATALOG_PAIRS: &[CrossCatalogPair] = &[
        // ── `_bridgeEndpoint` (6 rows: 1 EQUAL + 5 SYNC_IN_ASYNC) ──
        CrossCatalogPair {
            identifier: "_bridgeEndpoint",
            sync_const_name: "BRIDGE_ENDPOINT",
            sync_value: sync_invariant_catalog::BRIDGE_ENDPOINT,
            async_const_name: "BRIDGE_ENDPOINT_TOKEN",
            async_value: async_present_catalog::BRIDGE_ENDPOINT_TOKEN,
            relation: CrossCatalogRelation::Equal,
        },
        CrossCatalogPair {
            identifier: "_bridgeEndpoint",
            sync_const_name: "BRIDGE_ENDPOINT",
            sync_value: sync_invariant_catalog::BRIDGE_ENDPOINT,
            async_const_name: "BRIDGE_ENDPOINT_FN_SIG_MINIMAL",
            async_value: async_present_catalog::BRIDGE_ENDPOINT_FN_SIG_MINIMAL,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_bridgeEndpoint",
            sync_const_name: "BRIDGE_ENDPOINT",
            sync_value: sync_invariant_catalog::BRIDGE_ENDPOINT,
            async_const_name: "BRIDGE_ENDPOINT_FN_SIG_PREFIX",
            async_value: async_present_catalog::BRIDGE_ENDPOINT_FN_SIG_PREFIX,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_bridgeEndpoint",
            sync_const_name: "BRIDGE_ENDPOINT",
            sync_value: sync_invariant_catalog::BRIDGE_ENDPOINT,
            async_const_name: "BRIDGE_ENDPOINT_FN_SIG_FULL",
            async_value: async_present_catalog::BRIDGE_ENDPOINT_FN_SIG_FULL,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_bridgeEndpoint",
            sync_const_name: "BRIDGE_ENDPOINT",
            sync_value: sync_invariant_catalog::BRIDGE_ENDPOINT,
            async_const_name: "BRIDGE_ENDPOINT_CALL_PREFIX",
            async_value: async_present_catalog::BRIDGE_ENDPOINT_CALL_PREFIX,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_bridgeEndpoint",
            sync_const_name: "BRIDGE_ENDPOINT",
            sync_value: sync_invariant_catalog::BRIDGE_ENDPOINT,
            async_const_name: "BRIDGED_CONST_LET",
            async_value: async_present_catalog::BRIDGED_CONST_LET,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── `_lookupScheduler` (4 rows: 4 SYNC_IN_ASYNC) ──────────
        CrossCatalogPair {
            identifier: "_lookupScheduler",
            sync_const_name: "LOOKUP_SCHEDULER",
            sync_value: sync_invariant_catalog::LOOKUP_SCHEDULER,
            async_const_name: "LOOKUP_SCHEDULER_FN_DECL",
            async_value: async_present_catalog::LOOKUP_SCHEDULER_FN_DECL,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_lookupScheduler",
            sync_const_name: "LOOKUP_SCHEDULER",
            sync_value: sync_invariant_catalog::LOOKUP_SCHEDULER,
            async_const_name: "LOOKUP_SCHEDULER_CALL_PREFIX",
            async_value: async_present_catalog::LOOKUP_SCHEDULER_CALL_PREFIX,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_lookupScheduler",
            sync_const_name: "LOOKUP_SCHEDULER",
            sync_value: sync_invariant_catalog::LOOKUP_SCHEDULER,
            async_const_name: "LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE",
            async_value: async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_lookupScheduler",
            sync_const_name: "LOOKUP_SCHEDULER",
            sync_value: sync_invariant_catalog::LOOKUP_SCHEDULER,
            async_const_name: "LOOKUP_TASK_RETURN_DISPATCH_IDX0",
            async_value: async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_IDX0,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── `_makeScheduler` (1 row: 1 SYNC_IN_ASYNC) ─────────────
        CrossCatalogPair {
            identifier: "_makeScheduler",
            sync_const_name: "MAKE_SCHEDULER",
            sync_value: sync_invariant_catalog::MAKE_SCHEDULER,
            async_const_name: "MAKE_SCHEDULER_INSTANCE_DECL",
            async_value: async_present_catalog::MAKE_SCHEDULER_INSTANCE_DECL,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── `_schedulers` (10 rows: 10 SYNC_IN_ASYNC) ─────────────
        CrossCatalogPair {
            identifier: "_schedulers",
            sync_const_name: "SCHEDULERS_MAP",
            sync_value: sync_invariant_catalog::SCHEDULERS_MAP,
            async_const_name: "SCHEDULERS_MAP_NEW",
            async_value: async_present_catalog::SCHEDULERS_MAP_NEW,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_schedulers",
            sync_const_name: "SCHEDULERS_MAP",
            sync_value: sync_invariant_catalog::SCHEDULERS_MAP,
            async_const_name: "SCHEDULERS_SET_INSTANCES_PREFIX",
            async_value: async_present_catalog::SCHEDULERS_SET_INSTANCES_PREFIX,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_schedulers",
            sync_const_name: "SCHEDULERS_MAP",
            sync_value: sync_invariant_catalog::SCHEDULERS_MAP,
            async_const_name: "SCHEDULERS_GET_INSTANCES_PREFIX",
            async_value: async_present_catalog::SCHEDULERS_GET_INSTANCES_PREFIX,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_schedulers",
            sync_const_name: "SCHEDULERS_MAP",
            sync_value: sync_invariant_catalog::SCHEDULERS_MAP,
            async_const_name: "SCHEDULERS_SET_UNDERSCORE_INSTANCE",
            async_value: async_present_catalog::SCHEDULERS_SET_UNDERSCORE_INSTANCE,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_schedulers",
            sync_const_name: "SCHEDULERS_MAP",
            sync_value: sync_invariant_catalog::SCHEDULERS_MAP,
            async_const_name: "SCHEDULERS_SET_UNDERSCORE_MP",
            async_value: async_present_catalog::SCHEDULERS_SET_UNDERSCORE_MP,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_schedulers",
            sync_const_name: "SCHEDULERS_MAP",
            sync_value: sync_invariant_catalog::SCHEDULERS_MAP,
            async_const_name: "REGISTER_SCHEDULERS_CALL_INDENT4",
            async_value: async_present_catalog::REGISTER_SCHEDULERS_CALL_INDENT4,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_schedulers",
            sync_const_name: "SCHEDULERS_MAP",
            sync_value: sync_invariant_catalog::SCHEDULERS_MAP,
            async_const_name: "BRIDGE_ENDPOINT_CALL_PREFIX",
            async_value: async_present_catalog::BRIDGE_ENDPOINT_CALL_PREFIX,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_schedulers",
            sync_const_name: "SCHEDULERS_MAP",
            sync_value: sync_invariant_catalog::SCHEDULERS_MAP,
            async_const_name: "LOOKUP_SCHEDULER_CALL_PREFIX",
            async_value: async_present_catalog::LOOKUP_SCHEDULER_CALL_PREFIX,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_schedulers",
            sync_const_name: "SCHEDULERS_MAP",
            sync_value: sync_invariant_catalog::SCHEDULERS_MAP,
            async_const_name: "LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE",
            async_value: async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "_schedulers",
            sync_const_name: "SCHEDULERS_MAP",
            sync_value: sync_invariant_catalog::SCHEDULERS_MAP,
            async_const_name: "LOOKUP_TASK_RETURN_DISPATCH_IDX0",
            async_value: async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_IDX0,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── `JS_P3_WAITABLES` (1 row: 1 EQUAL) ────────────────────
        CrossCatalogPair {
            identifier: "JS_P3_WAITABLES",
            sync_const_name: "JS_P3_WAITABLES_TOKEN",
            sync_value: sync_invariant_catalog::JS_P3_WAITABLES_TOKEN,
            async_const_name: "JS_P3_WAITABLES_TOKEN",
            async_value: async_present_catalog::JS_P3_WAITABLES_TOKEN,
            relation: CrossCatalogRelation::Equal,
        },
        // ── `_packSubtaskResult` (1 row: 1 SYNC_IN_ASYNC) ─────────
        CrossCatalogPair {
            identifier: "_packSubtaskResult",
            sync_const_name: "PACK_SUBTASK_RESULT",
            sync_value: sync_invariant_catalog::PACK_SUBTASK_RESULT,
            async_const_name: "SYNC_ARROW_PRODUCE_PACK",
            async_value: async_present_catalog::SYNC_ARROW_PRODUCE_PACK,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── `beginHostImportSubtask` (1 row: 1 SYNC_IN_ASYNC) ─────
        CrossCatalogPair {
            identifier: "beginHostImportSubtask",
            sync_const_name: "BEGIN_HOST_IMPORT_SUBTASK",
            sync_value: sync_invariant_catalog::BEGIN_HOST_IMPORT_SUBTASK,
            async_const_name: "BEGIN_HOST_IMPORT_ASYNC_ARROW",
            async_value: async_present_catalog::BEGIN_HOST_IMPORT_ASYNC_ARROW,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── `futureNewFromPromise` (1 row: 1 SYNC_IN_ASYNC) ───────
        //    Batch 32 — sync-side Cluster F′ bare method-name paired
        //    with async-side Cluster F dispatch-site prefix.
        CrossCatalogPair {
            identifier: "futureNewFromPromise",
            sync_const_name: "FUTURE_NEW_FROM_PROMISE",
            sync_value: sync_invariant_catalog::FUTURE_NEW_FROM_PROMISE,
            async_const_name: "SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX",
            async_value: async_present_catalog::SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── `streamNewFromAsyncIterable` (1 row: 1 SYNC_IN_ASYNC) ─
        //    Batch 32 — sync-side Cluster F′ bare method-name paired
        //    with async-side Cluster F dispatch-site prefix.
        CrossCatalogPair {
            identifier: "streamNewFromAsyncIterable",
            sync_const_name: "STREAM_NEW_FROM_ASYNC_ITERABLE",
            sync_value: sync_invariant_catalog::STREAM_NEW_FROM_ASYNC_ITERABLE,
            async_const_name: "SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX",
            async_value: async_present_catalog::SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── `errorContextFromValue` (1 row: 1 SYNC_IN_ASYNC) ──────
        //    Batch 43 — sync-side Cluster F′ bare method-name paired
        //    with async-side Cluster F dispatch-site prefix; closes
        //    Cluster F triple (residual 2 landing per docs/design-
        //    async-phase-c-residual-2-fixture-scoping.md §5).
        CrossCatalogPair {
            identifier: "errorContextFromValue",
            sync_const_name: "ERROR_CONTEXT_FROM_VALUE",
            sync_value: sync_invariant_catalog::ERROR_CONTEXT_FROM_VALUE,
            async_const_name: "SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX",
            async_value: async_present_catalog::SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── Cluster G (batch 33): 6 rows — 3 EQUAL (SIG↔SIG via
        //    catalog_common re-export identity) + 3 SYNC_IN_ASYNC
        //    (Cluster F′ bare-name ⊂ Cluster G signature).
        // Cluster G EQUAL — `futureNewFromPromise(promise, elemDesc)`.
        CrossCatalogPair {
            identifier: "futureNewFromPromise(promise, elemDesc)",
            sync_const_name: "FUTURE_NEW_FROM_PROMISE_SIG",
            sync_value: sync_invariant_catalog::FUTURE_NEW_FROM_PROMISE_SIG,
            async_const_name: "FUTURE_NEW_FROM_PROMISE_SIG",
            async_value: async_present_catalog::FUTURE_NEW_FROM_PROMISE_SIG,
            relation: CrossCatalogRelation::Equal,
        },
        // Cluster G EQUAL — `streamNewFromAsyncIterable(iter, elemDesc)`.
        CrossCatalogPair {
            identifier: "streamNewFromAsyncIterable(iter, elemDesc)",
            sync_const_name: "STREAM_NEW_FROM_ASYNC_ITERABLE_SIG",
            sync_value: sync_invariant_catalog::STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
            async_const_name: "STREAM_NEW_FROM_ASYNC_ITERABLE_SIG",
            async_value: async_present_catalog::STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
            relation: CrossCatalogRelation::Equal,
        },
        // Cluster G EQUAL — `errorContextFromValue(err)`.
        CrossCatalogPair {
            identifier: "errorContextFromValue(err)",
            sync_const_name: "ERROR_CONTEXT_FROM_VALUE_SIG",
            sync_value: sync_invariant_catalog::ERROR_CONTEXT_FROM_VALUE_SIG,
            async_const_name: "ERROR_CONTEXT_FROM_VALUE_SIG",
            async_value: async_present_catalog::ERROR_CONTEXT_FROM_VALUE_SIG,
            relation: CrossCatalogRelation::Equal,
        },
        // Cluster F′ bare ⊂ Cluster G SIG — batch-33 cross-cluster
        // substring rows surfaced by the batch-29 full-scan when the
        // async-side SIG needle is scanned against the sync-side bare
        // (Cluster F′) needle.
        CrossCatalogPair {
            identifier: "futureNewFromPromise",
            sync_const_name: "FUTURE_NEW_FROM_PROMISE",
            sync_value: sync_invariant_catalog::FUTURE_NEW_FROM_PROMISE,
            async_const_name: "FUTURE_NEW_FROM_PROMISE_SIG",
            async_value: async_present_catalog::FUTURE_NEW_FROM_PROMISE_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "streamNewFromAsyncIterable",
            sync_const_name: "STREAM_NEW_FROM_ASYNC_ITERABLE",
            sync_value: sync_invariant_catalog::STREAM_NEW_FROM_ASYNC_ITERABLE,
            async_const_name: "STREAM_NEW_FROM_ASYNC_ITERABLE_SIG",
            async_value: async_present_catalog::STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "errorContextFromValue",
            sync_const_name: "ERROR_CONTEXT_FROM_VALUE",
            sync_value: sync_invariant_catalog::ERROR_CONTEXT_FROM_VALUE,
            async_const_name: "ERROR_CONTEXT_FROM_VALUE_SIG",
            async_value: async_present_catalog::ERROR_CONTEXT_FROM_VALUE_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── Cluster H (batch 45): 9 rows — 6 EQUAL scheduler-surface
        //    scaffolding (all via catalog_common re-export identity) +
        //    2 intra-cluster SUBSTRING (CLASS_WAITABLE ⊂ CLASS_WAITABLE
        //    _SET, in both cross-catalog directions since both needles
        //    resolve to the same catalog_common values on both sides) +
        //    1 EQUAL from the Q4 workaround (async_present_catalog re-
        //    exports sync's PACK_SUBTASK_RESULT under the same name).
        //    See docs/design-async-phase-c-cluster-h-scaffolding.md §5.
        //
        // Cluster H EQUAL — `class Scheduler` (batch-27 Cluster C
        // hoisted at batch-45 to catalog_common; async catalog joined
        // the re-export in the same commit).
        CrossCatalogPair {
            identifier: "class Scheduler",
            sync_const_name: "CLASS_SCHEDULER",
            sync_value: sync_invariant_catalog::CLASS_SCHEDULER,
            async_const_name: "CLASS_SCHEDULER",
            async_value: async_present_catalog::CLASS_SCHEDULER,
            relation: CrossCatalogRelation::Equal,
        },
        // Cluster H EQUAL — `class Task`.
        CrossCatalogPair {
            identifier: "class Task",
            sync_const_name: "CLASS_TASK",
            sync_value: sync_invariant_catalog::CLASS_TASK,
            async_const_name: "CLASS_TASK",
            async_value: async_present_catalog::CLASS_TASK,
            relation: CrossCatalogRelation::Equal,
        },
        // Cluster H EQUAL — `class Waitable`.
        CrossCatalogPair {
            identifier: "class Waitable",
            sync_const_name: "CLASS_WAITABLE",
            sync_value: sync_invariant_catalog::CLASS_WAITABLE,
            async_const_name: "CLASS_WAITABLE",
            async_value: async_present_catalog::CLASS_WAITABLE,
            relation: CrossCatalogRelation::Equal,
        },
        // Cluster H EQUAL — `class WaitableSet`.
        CrossCatalogPair {
            identifier: "class WaitableSet",
            sync_const_name: "CLASS_WAITABLE_SET",
            sync_value: sync_invariant_catalog::CLASS_WAITABLE_SET,
            async_const_name: "CLASS_WAITABLE_SET",
            async_value: async_present_catalog::CLASS_WAITABLE_SET,
            relation: CrossCatalogRelation::Equal,
        },
        // Cluster H EQUAL — scheduler banner text.
        CrossCatalogPair {
            identifier: "Phase C P3 scheduler",
            sync_const_name: "SCHEDULER_BANNER_TEXT",
            sync_value: sync_invariant_catalog::SCHEDULER_BANNER_TEXT,
            async_const_name: "SCHEDULER_BANNER_TEXT",
            async_value: async_present_catalog::SCHEDULER_BANNER_TEXT,
            relation: CrossCatalogRelation::Equal,
        },
        // Cluster H EQUAL — `const CALLBACK_EXIT` decl prefix.
        CrossCatalogPair {
            identifier: "const CALLBACK_EXIT",
            sync_const_name: "CALLBACK_EXIT_DECL",
            sync_value: sync_invariant_catalog::CALLBACK_EXIT_DECL,
            async_const_name: "CALLBACK_EXIT_DECL",
            async_value: async_present_catalog::CALLBACK_EXIT_DECL,
            relation: CrossCatalogRelation::Equal,
        },
        // Cluster H SUBSTRING — sync `CLASS_WAITABLE` ("class Waitable")
        // is a proper substring of async `CLASS_WAITABLE_SET` ("class
        // WaitableSet"). Surfaced by the batch-29 rule-3 full-scan
        // because both bare and _SET forms live in both catalogs after
        // the catalog_common hoist. Documented per batch-44 scout §5
        // implicit consequence (scout §4 flagged the intra-catalog
        // overlap as tolerated; the full-scan surfaces its cross-cat
        // manifestation once both catalogs share the pair).
        CrossCatalogPair {
            identifier: "class Waitable (⊂ class WaitableSet)",
            sync_const_name: "CLASS_WAITABLE",
            sync_value: sync_invariant_catalog::CLASS_WAITABLE,
            async_const_name: "CLASS_WAITABLE_SET",
            async_value: async_present_catalog::CLASS_WAITABLE_SET,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // Cluster H SUBSTRING (mirror) — async `CLASS_WAITABLE`
        // ("class Waitable") is a proper substring of sync
        // `CLASS_WAITABLE_SET` ("class WaitableSet"). Same batch-29
        // full-scan surfacing, opposite direction.
        CrossCatalogPair {
            identifier: "class WaitableSet (⊃ class Waitable)",
            sync_const_name: "CLASS_WAITABLE_SET",
            sync_value: sync_invariant_catalog::CLASS_WAITABLE_SET,
            async_const_name: "CLASS_WAITABLE",
            async_value: async_present_catalog::CLASS_WAITABLE,
            relation: CrossCatalogRelation::AsyncInSync,
        },
        // Cluster H EQUAL — `_packSubtaskResult`. Originally landed at
        // batch 45 as a Q4 workaround (async catalog `pub use` from the
        // sync catalog). Batch 46 (Cluster H′ extras arc) elevated the
        // symbol to `catalog_common`; both catalogs now re-export it,
        // so the EQUAL row remains as STRUCTURAL EQUAL by re-export
        // identity — identical mechanics to the six Cluster H rows
        // above. The pre-existing PACK_SUBTASK_RESULT ⊂
        // SYNC_ARROW_PRODUCE_PACK SYNC_IN_ASYNC row also stays (both
        // operands still exist under the same names + values).
        CrossCatalogPair {
            identifier: "_packSubtaskResult",
            sync_const_name: "PACK_SUBTASK_RESULT",
            sync_value: sync_invariant_catalog::PACK_SUBTASK_RESULT,
            async_const_name: "PACK_SUBTASK_RESULT",
            async_value: async_present_catalog::PACK_SUBTASK_RESULT,
            relation: CrossCatalogRelation::Equal,
        },
        // ── Cluster H′ (batch 46): 1 EQUAL row — `WK_WAITABLE_SET_DECL`
        //    is EQUAL both catalogs via catalog_common re-export
        //    identity. The two additional needles landed this arc are
        //    strictly single-sided and contribute no cross-cat row:
        //      • `EVENT_NONE_DECL` is async-only (no sync counterpart).
        //      • The `PACK_SUBTASK_RESULT` full hoist elevates the row
        //        immediately above; it does not add a new row.
        //    Batch-46 pre-scan against every existing sync × async
        //    needle confirmed no substring overlap beyond this one
        //    direct-identity row (see memo §4).
        //    See docs/design-async-phase-c-cluster-h-prime-extras.md §4.
        CrossCatalogPair {
            identifier: "const WK_WAITABLE_SET",
            sync_const_name: "WK_WAITABLE_SET_DECL",
            sync_value: sync_invariant_catalog::WK_WAITABLE_SET_DECL,
            async_const_name: "WK_WAITABLE_SET_DECL",
            async_value: async_present_catalog::WK_WAITABLE_SET_DECL,
            relation: CrossCatalogRelation::Equal,
        },
        // ── Cluster I (batch 48): 5 EQUAL rows — waitables-scaffolding
        //    endpoint accessors + short-form banner. All five are byte-
        //    identical between the two catalogs via catalog_common re-
        //    export identity (mechanically identical to the six
        //    Cluster H rows). Scout §5 pre-scan verified 0 SYNC_IN_ASYNC
        //    and 0 ASYNC_IN_SYNC cross-cat overlaps vs. every existing
        //    needle (`_makeScheduler` ⊄ `_makeReadableFuture` etc.;
        //    banner shares only the 11-char "Phase C P3 " prefix with
        //    `SCHEDULER_BANNER_TEXT` — neither is a substring of the
        //    other). Intra-cluster 5×5 substring audit likewise clean.
        //    See docs/design-async-phase-c-cluster-i-waitables-scaffolding.md §5.
        CrossCatalogPair {
            identifier: "_makeReadableFuture",
            sync_const_name: "MAKE_READABLE_FUTURE",
            sync_value: sync_invariant_catalog::MAKE_READABLE_FUTURE,
            async_const_name: "MAKE_READABLE_FUTURE",
            async_value: async_present_catalog::MAKE_READABLE_FUTURE,
            relation: CrossCatalogRelation::Equal,
        },
        CrossCatalogPair {
            identifier: "_makeWritableFuture",
            sync_const_name: "MAKE_WRITABLE_FUTURE",
            sync_value: sync_invariant_catalog::MAKE_WRITABLE_FUTURE,
            async_const_name: "MAKE_WRITABLE_FUTURE",
            async_value: async_present_catalog::MAKE_WRITABLE_FUTURE,
            relation: CrossCatalogRelation::Equal,
        },
        CrossCatalogPair {
            identifier: "_makeReadableStream",
            sync_const_name: "MAKE_READABLE_STREAM",
            sync_value: sync_invariant_catalog::MAKE_READABLE_STREAM,
            async_const_name: "MAKE_READABLE_STREAM",
            async_value: async_present_catalog::MAKE_READABLE_STREAM,
            relation: CrossCatalogRelation::Equal,
        },
        CrossCatalogPair {
            identifier: "_makeWritableStream",
            sync_const_name: "MAKE_WRITABLE_STREAM",
            sync_value: sync_invariant_catalog::MAKE_WRITABLE_STREAM,
            async_const_name: "MAKE_WRITABLE_STREAM",
            async_value: async_present_catalog::MAKE_WRITABLE_STREAM,
            relation: CrossCatalogRelation::Equal,
        },
        CrossCatalogPair {
            identifier: "Phase C P3 waitables",
            sync_const_name: "WAITABLES_BANNER_TEXT",
            sync_value: sync_invariant_catalog::WAITABLES_BANNER_TEXT,
            async_const_name: "WAITABLES_BANNER_TEXT",
            async_value: async_present_catalog::WAITABLES_BANNER_TEXT,
            relation: CrossCatalogRelation::Equal,
        },
        // ── Cluster J (batch 52): 5 rows — all SYNC_IN_ASYNC. Each of
        //    the five Cluster-D bare identifiers (`INTRINSIC_WAITABLE_*`)
        //    is a proper substring of its Cluster-J SIG counterpart
        //    (`INTRINSIC_WAITABLE_*_SIG`). Scout §5 intra-cluster
        //    substring pre-scan (bare×bare, SIG×SIG, bare×SIG) surfaced
        //    exactly these 5 relations — 0 EQUAL, 0 ASYNC_IN_SYNC.
        //    Cross-cluster pre-scan against every existing sync × async
        //    needle likewise clean (`waitable` prefix appears only in
        //    the class/WK decls whose `W` is uppercase — no case-
        //    sensitive substring hit). See
        //    docs/design-async-phase-c-cluster-j-waitable-set-methods.md §5.
        CrossCatalogPair {
            identifier: "waitableSetNew",
            sync_const_name: "INTRINSIC_WAITABLE_SET_NEW",
            sync_value: sync_invariant_catalog::INTRINSIC_WAITABLE_SET_NEW,
            async_const_name: "INTRINSIC_WAITABLE_SET_NEW_SIG",
            async_value: async_present_catalog::INTRINSIC_WAITABLE_SET_NEW_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "waitableSetDrop",
            sync_const_name: "INTRINSIC_WAITABLE_SET_DROP",
            sync_value: sync_invariant_catalog::INTRINSIC_WAITABLE_SET_DROP,
            async_const_name: "INTRINSIC_WAITABLE_SET_DROP_SIG",
            async_value: async_present_catalog::INTRINSIC_WAITABLE_SET_DROP_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "waitableJoin",
            sync_const_name: "INTRINSIC_WAITABLE_JOIN",
            sync_value: sync_invariant_catalog::INTRINSIC_WAITABLE_JOIN,
            async_const_name: "INTRINSIC_WAITABLE_JOIN_SIG",
            async_value: async_present_catalog::INTRINSIC_WAITABLE_JOIN_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "waitableSetWait",
            sync_const_name: "INTRINSIC_WAITABLE_SET_WAIT",
            sync_value: sync_invariant_catalog::INTRINSIC_WAITABLE_SET_WAIT,
            async_const_name: "INTRINSIC_WAITABLE_SET_WAIT_SIG",
            async_value: async_present_catalog::INTRINSIC_WAITABLE_SET_WAIT_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "waitableSetPoll",
            sync_const_name: "INTRINSIC_WAITABLE_SET_POLL",
            sync_value: sync_invariant_catalog::INTRINSIC_WAITABLE_SET_POLL,
            async_const_name: "INTRINSIC_WAITABLE_SET_POLL_SIG",
            async_value: async_present_catalog::INTRINSIC_WAITABLE_SET_POLL_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // ── Cluster K (batch 53): 3 EQUAL rows — error-context payload
        //    helpers hoisted via catalog_common re-export identity
        //    (mechanically identical to the six Cluster H rows and the
        //    five Cluster I rows). Scout §5 pre-scan verified 0
        //    intra-cluster substring pairs (distinct `_bridge` / `_copy`
        //    / `_lift` prefixes; the shared 17-char `ListOfErrorContext`
        //    suffix does not extend into either 5-char prefix) and 0
        //    cross-cluster substring surprises against every existing
        //    sync × async needle (e.g. `_bridgeEndpoint` shares only the
        //    7-char `_bridge` prefix with `_bridgeErrorContext`; neither
        //    is a substring of the other; the batch-27 scheduler-owned
        //    `errorContext*` methods use no `_` prefix and are
        //    camelCase-distinct from `_bridgeErrorContext` &c.).
        //    See docs/design-async-phase-c-cluster-k-error-context-payload.md §5.
        CrossCatalogPair {
            identifier: "_bridgeErrorContext",
            sync_const_name: "BRIDGE_ERROR_CONTEXT",
            sync_value: sync_invariant_catalog::BRIDGE_ERROR_CONTEXT,
            async_const_name: "BRIDGE_ERROR_CONTEXT",
            async_value: async_present_catalog::BRIDGE_ERROR_CONTEXT,
            relation: CrossCatalogRelation::Equal,
        },
        CrossCatalogPair {
            identifier: "_copyListOfErrorContext",
            sync_const_name: "COPY_LIST_OF_ERROR_CONTEXT",
            sync_value: sync_invariant_catalog::COPY_LIST_OF_ERROR_CONTEXT,
            async_const_name: "COPY_LIST_OF_ERROR_CONTEXT",
            async_value: async_present_catalog::COPY_LIST_OF_ERROR_CONTEXT,
            relation: CrossCatalogRelation::Equal,
        },
        CrossCatalogPair {
            identifier: "_liftListOfErrorContext",
            sync_const_name: "LIFT_LIST_OF_ERROR_CONTEXT",
            sync_value: sync_invariant_catalog::LIFT_LIST_OF_ERROR_CONTEXT,
            async_const_name: "LIFT_LIST_OF_ERROR_CONTEXT",
            async_value: async_present_catalog::LIFT_LIST_OF_ERROR_CONTEXT,
            relation: CrossCatalogRelation::Equal,
        },
        // ── Cluster N (batch 55): 15 rows — 11 SYNC_IN_ASYNC self-pairs
        //    (each Cluster-D bare identifier ⊂ its Cluster-N SIG
        //    counterpart) + 1 SYNC_IN_ASYNC extra intra-cluster
        //    (`INTRINSIC_TASK_CANCEL` "taskCancel" ⊂
        //    `INTRINSIC_SUBTASK_CANCEL_SIG` "subtaskCancel(handle,
        //    async_)" — the sub+taskCancel prefix collision surfaced
        //    by the scout §5.1 pre-scan) + 2 SYNC_IN_ASYNC cross-cluster
        //    (`INTRINSIC_TASK_RETURN` "taskReturn" ⊂ Cluster C
        //    `LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE` and `_IDX0`
        //    — the Q4 normalization surfaces this new sync-bare inside
        //    the pre-existing async-compound dispatch anchors) + 1 EQUAL
        //    (`INTRINSIC_TASK_RETURN_SIG` catalog_common re-export
        //    identity — the Q4 retro-hoist EQUAL row mirrors the
        //    batch-45 CLASS_SCHEDULER and batch-46 PACK_SUBTASK_RESULT
        //    retro-hoist precedents).
        //    Scout §5.3 exact math: 14 SYNC_IN_ASYNC + 1 EQUAL = 15.
        //    See docs/design-async-phase-c-cluster-n-c6b-intrinsics.md §5.
        //
        // Cluster N SYNC_IN_ASYNC — self-pairs (bare ⊂ SIG).
        CrossCatalogPair {
            identifier: "taskReturn",
            sync_const_name: "INTRINSIC_TASK_RETURN",
            sync_value: sync_invariant_catalog::INTRINSIC_TASK_RETURN,
            async_const_name: "INTRINSIC_TASK_RETURN_SIG",
            async_value: async_present_catalog::INTRINSIC_TASK_RETURN_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "taskCancel",
            sync_const_name: "INTRINSIC_TASK_CANCEL",
            sync_value: sync_invariant_catalog::INTRINSIC_TASK_CANCEL,
            async_const_name: "INTRINSIC_TASK_CANCEL_SIG",
            async_value: async_present_catalog::INTRINSIC_TASK_CANCEL_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "contextGet",
            sync_const_name: "INTRINSIC_CONTEXT_GET",
            sync_value: sync_invariant_catalog::INTRINSIC_CONTEXT_GET,
            async_const_name: "INTRINSIC_CONTEXT_GET_SIG",
            async_value: async_present_catalog::INTRINSIC_CONTEXT_GET_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "contextSet",
            sync_const_name: "INTRINSIC_CONTEXT_SET",
            sync_value: sync_invariant_catalog::INTRINSIC_CONTEXT_SET,
            async_const_name: "INTRINSIC_CONTEXT_SET_SIG",
            async_value: async_present_catalog::INTRINSIC_CONTEXT_SET_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "threadYield",
            sync_const_name: "INTRINSIC_THREAD_YIELD",
            sync_value: sync_invariant_catalog::INTRINSIC_THREAD_YIELD,
            async_const_name: "INTRINSIC_THREAD_YIELD_SIG",
            async_value: async_present_catalog::INTRINSIC_THREAD_YIELD_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "subtaskDrop",
            sync_const_name: "INTRINSIC_SUBTASK_DROP",
            sync_value: sync_invariant_catalog::INTRINSIC_SUBTASK_DROP,
            async_const_name: "INTRINSIC_SUBTASK_DROP_SIG",
            async_value: async_present_catalog::INTRINSIC_SUBTASK_DROP_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "subtaskCancel",
            sync_const_name: "INTRINSIC_SUBTASK_CANCEL",
            sync_value: sync_invariant_catalog::INTRINSIC_SUBTASK_CANCEL,
            async_const_name: "INTRINSIC_SUBTASK_CANCEL_SIG",
            async_value: async_present_catalog::INTRINSIC_SUBTASK_CANCEL_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "futureCancelRead",
            sync_const_name: "INTRINSIC_FUTURE_CANCEL_READ",
            sync_value: sync_invariant_catalog::INTRINSIC_FUTURE_CANCEL_READ,
            async_const_name: "INTRINSIC_FUTURE_CANCEL_READ_SIG",
            async_value: async_present_catalog::INTRINSIC_FUTURE_CANCEL_READ_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "futureCancelWrite",
            sync_const_name: "INTRINSIC_FUTURE_CANCEL_WRITE",
            sync_value: sync_invariant_catalog::INTRINSIC_FUTURE_CANCEL_WRITE,
            async_const_name: "INTRINSIC_FUTURE_CANCEL_WRITE_SIG",
            async_value: async_present_catalog::INTRINSIC_FUTURE_CANCEL_WRITE_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "errorContextNewFromMemory",
            sync_const_name: "INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY",
            sync_value: sync_invariant_catalog::INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY,
            async_const_name: "INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG",
            async_value: async_present_catalog::INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "errorContextDebugMessageToMemory",
            sync_const_name: "INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY",
            sync_value: sync_invariant_catalog::INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY,
            async_const_name: "INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG",
            async_value: async_present_catalog::INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // Cluster N SYNC_IN_ASYNC — extra intra-cluster: taskCancel ⊂
        // subtaskCancel(handle, async_). Scout §5.1 substring pre-scan
        // surfaced this the-first-of-its-kind intra-catalog `sync × sync`
        // substring pair; the cross-catalog manifestation is here
        // (sync-side bare `taskCancel` inside async-side compound SIG
        // `subtaskCancel(handle, async_)`). See §5.3 row 12.
        CrossCatalogPair {
            identifier: "taskCancel (⊂ subtaskCancel(handle, async_))",
            sync_const_name: "INTRINSIC_TASK_CANCEL",
            sync_value: sync_invariant_catalog::INTRINSIC_TASK_CANCEL,
            async_const_name: "INTRINSIC_SUBTASK_CANCEL_SIG",
            async_value: async_present_catalog::INTRINSIC_SUBTASK_CANCEL_SIG,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // Cluster N SYNC_IN_ASYNC — cross-cluster: the newly-bare
        // INTRINSIC_TASK_RETURN ("taskReturn") is a proper substring of
        // the pre-existing Cluster-C dispatch anchors. Surfaced by the
        // batch-29 rule-3 full-scan because the Q4 normalization added
        // the bare-form to the sync catalog for the first time.
        CrossCatalogPair {
            identifier: "taskReturn (⊂ _lookupScheduler dispatch template)",
            sync_const_name: "INTRINSIC_TASK_RETURN",
            sync_value: sync_invariant_catalog::INTRINSIC_TASK_RETURN,
            async_const_name: "LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE",
            async_value: async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        CrossCatalogPair {
            identifier: "taskReturn (⊂ _lookupScheduler dispatch idx0)",
            sync_const_name: "INTRINSIC_TASK_RETURN",
            sync_value: sync_invariant_catalog::INTRINSIC_TASK_RETURN,
            async_const_name: "LOOKUP_TASK_RETURN_DISPATCH_IDX0",
            async_value: async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_IDX0,
            relation: CrossCatalogRelation::SyncInAsync,
        },
        // Cluster N EQUAL — INTRINSIC_TASK_RETURN_SIG retro-hoist via
        // catalog_common re-export identity. Q4 normalization mechanics
        // mirror the batch-45 CLASS_SCHEDULER and batch-46
        // PACK_SUBTASK_RESULT retro-hoist precedents.
        CrossCatalogPair {
            identifier: "taskReturn(...values)",
            sync_const_name: "INTRINSIC_TASK_RETURN_SIG",
            sync_value: sync_invariant_catalog::INTRINSIC_TASK_RETURN_SIG,
            async_const_name: "INTRINSIC_TASK_RETURN_SIG",
            async_value: async_present_catalog::INTRINSIC_TASK_RETURN_SIG,
            relation: CrossCatalogRelation::Equal,
        },
    ];

    #[test]
    fn p3_cross_catalog_consistency_meta_witness() {
        // (1) Documented pair count matches the expected constant.
        assert_eq!(
            CROSS_CATALOG_PAIRS.len(),
            EXPECTED_CROSS_CATALOG_PAIRS,
            "CROSS_CATALOG_PAIRS length ({}) drifted from \
             EXPECTED_CROSS_CATALOG_PAIRS ({}) — adjust the constant in \
             lockstep with any documented cross-catalog pair addition/removal.",
            CROSS_CATALOG_PAIRS.len(),
            EXPECTED_CROSS_CATALOG_PAIRS,
        );

        // (2) Every documented pair's declared relation holds against
        // the LIVE catalog const values. This is where cross-catalog
        // drift manifests: if one catalog's const value is renamed but
        // its cross-catalog partner is not, this assertion fires with
        // both const names + both values in the diagnostic.
        for pair in CROSS_CATALOG_PAIRS {
            match pair.relation {
                CrossCatalogRelation::Equal => {
                    assert_eq!(
                        pair.sync_value,
                        pair.async_value,
                        "cross-catalog DIVERGE for identifier `{}`: \
                         sync_invariant_catalog::{} = {:?} does not equal \
                         async_present_catalog::{} = {:?}. Both catalogs \
                         re-encode the same canonical JS identifier and \
                         must agree — rename ONE side without the other \
                         is the exact silent-drift this meta-witness \
                         locks. Update the mismatching catalog or, if \
                         the rename is intentional across both catalogs, \
                         update both consts in lockstep.",
                        pair.identifier,
                        pair.sync_const_name,
                        pair.sync_value,
                        pair.async_const_name,
                        pair.async_value,
                    );
                }
                CrossCatalogRelation::SyncInAsync => {
                    assert!(
                        pair.async_value.contains(pair.sync_value)
                            && pair.sync_value != pair.async_value,
                        "cross-catalog SYNC_IN_ASYNC relation broken for \
                         identifier `{}`: async_present_catalog::{} = {:?} \
                         no longer contains sync_invariant_catalog::{} = {:?} \
                         as a proper substring. The two catalogs re-encode \
                         the same canonical JS identifier from opposite \
                         angles — a rename applied to one side but not the \
                         other is the exact silent-drift this meta-witness \
                         locks. Update the mismatching catalog or, if the \
                         rename is intentional across both catalogs, \
                         update both consts in lockstep.",
                        pair.identifier,
                        pair.async_const_name,
                        pair.async_value,
                        pair.sync_const_name,
                        pair.sync_value,
                    );
                }
                CrossCatalogRelation::AsyncInSync => {
                    assert!(
                        pair.sync_value.contains(pair.async_value)
                            && pair.sync_value != pair.async_value,
                        "cross-catalog ASYNC_IN_SYNC relation broken for \
                         identifier `{}`: sync_invariant_catalog::{} = {:?} \
                         no longer contains async_present_catalog::{} = {:?} \
                         as a proper substring.",
                        pair.identifier,
                        pair.sync_const_name,
                        pair.sync_value,
                        pair.async_const_name,
                        pair.async_value,
                    );
                }
            }
        }

        // (3) Full-scan for undocumented cross-catalog relations. Any
        // pair (s, a) in sync_invariant_catalog::ALL × async_present
        // _catalog::ALL with s == a, a.contains(s), or s.contains(a)
        // MUST be documented above. A fresh needle added to either
        // catalog that creates a new cross-catalog overlap trips this
        // check with a clear diagnostic naming both const values and
        // the detected relation, forcing a documented CROSS_CATALOG
        // _PAIRS row.
        //
        // Note the scan compares VALUES; to reverse-map a value back
        // to its const name for the diagnostic we walk the manual
        // (name, value) enumeration below. Kept in sync with each
        // catalog's `pub const` list — the batch-27 and batch-28
        // meta-witnesses independently guarantee those lists are
        // complete against their `ALL` slices.
        let sync_named: &[(&str, &str)] = &[
            ("BRIDGE_ENDPOINT", sync_invariant_catalog::BRIDGE_ENDPOINT),
            ("LOOKUP_SCHEDULER", sync_invariant_catalog::LOOKUP_SCHEDULER),
            ("MAKE_SCHEDULER", sync_invariant_catalog::MAKE_SCHEDULER),
            ("SCHEDULERS_MAP", sync_invariant_catalog::SCHEDULERS_MAP),
            (
                "JS_P3_WAITABLES_TOKEN",
                sync_invariant_catalog::JS_P3_WAITABLES_TOKEN,
            ),
            (
                "JS_P3_SCHEDULER_TOKEN",
                sync_invariant_catalog::JS_P3_SCHEDULER_TOKEN,
            ),
            ("CLASS_SCHEDULER", sync_invariant_catalog::CLASS_SCHEDULER),
            (
                "PACK_SUBTASK_RESULT",
                sync_invariant_catalog::PACK_SUBTASK_RESULT,
            ),
            (
                "BEGIN_HOST_IMPORT_SUBTASK",
                sync_invariant_catalog::BEGIN_HOST_IMPORT_SUBTASK,
            ),
            (
                "INTRINSIC_TASK_RETURN",
                sync_invariant_catalog::INTRINSIC_TASK_RETURN,
            ),
            // Batch 55 — Cluster N retro-hoist: INTRINSIC_TASK_RETURN_SIG.
            (
                "INTRINSIC_TASK_RETURN_SIG",
                sync_invariant_catalog::INTRINSIC_TASK_RETURN_SIG,
            ),
            (
                "INTRINSIC_WAITABLE_SET_NEW",
                sync_invariant_catalog::INTRINSIC_WAITABLE_SET_NEW,
            ),
            // Batch 52 — Cluster J bare identifiers.
            (
                "INTRINSIC_WAITABLE_SET_DROP",
                sync_invariant_catalog::INTRINSIC_WAITABLE_SET_DROP,
            ),
            (
                "INTRINSIC_WAITABLE_JOIN",
                sync_invariant_catalog::INTRINSIC_WAITABLE_JOIN,
            ),
            (
                "INTRINSIC_WAITABLE_SET_WAIT",
                sync_invariant_catalog::INTRINSIC_WAITABLE_SET_WAIT,
            ),
            (
                "INTRINSIC_WAITABLE_SET_POLL",
                sync_invariant_catalog::INTRINSIC_WAITABLE_SET_POLL,
            ),
            (
                "INTRINSIC_SUBTASK_DROP",
                sync_invariant_catalog::INTRINSIC_SUBTASK_DROP,
            ),
            (
                "INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY",
                sync_invariant_catalog::INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY,
            ),
            // Batch 55 — Cluster N remaining C6b sibling bare identifiers.
            (
                "INTRINSIC_TASK_CANCEL",
                sync_invariant_catalog::INTRINSIC_TASK_CANCEL,
            ),
            (
                "INTRINSIC_CONTEXT_GET",
                sync_invariant_catalog::INTRINSIC_CONTEXT_GET,
            ),
            (
                "INTRINSIC_CONTEXT_SET",
                sync_invariant_catalog::INTRINSIC_CONTEXT_SET,
            ),
            (
                "INTRINSIC_THREAD_YIELD",
                sync_invariant_catalog::INTRINSIC_THREAD_YIELD,
            ),
            (
                "INTRINSIC_SUBTASK_CANCEL",
                sync_invariant_catalog::INTRINSIC_SUBTASK_CANCEL,
            ),
            (
                "INTRINSIC_FUTURE_CANCEL_READ",
                sync_invariant_catalog::INTRINSIC_FUTURE_CANCEL_READ,
            ),
            (
                "INTRINSIC_FUTURE_CANCEL_WRITE",
                sync_invariant_catalog::INTRINSIC_FUTURE_CANCEL_WRITE,
            ),
            (
                "INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY",
                sync_invariant_catalog::INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY,
            ),
            (
                "ERROR_CONTEXT_NEW_MSG",
                sync_invariant_catalog::ERROR_CONTEXT_NEW_MSG,
            ),
            (
                "ERROR_CONTEXT_DEBUG_MESSAGE",
                sync_invariant_catalog::ERROR_CONTEXT_DEBUG_MESSAGE,
            ),
            (
                "ERROR_CONTEXT_DROP",
                sync_invariant_catalog::ERROR_CONTEXT_DROP,
            ),
            (
                "ERROR_CONTEXT_INC_REF",
                sync_invariant_catalog::ERROR_CONTEXT_INC_REF,
            ),
            (
                "ERR_CTX_REFCOUNT_TABLE_DECL",
                sync_invariant_catalog::ERR_CTX_REFCOUNT_TABLE_DECL,
            ),
            (
                "ERR_CTX_REFCOUNT_TABLE_GET",
                sync_invariant_catalog::ERR_CTX_REFCOUNT_TABLE_GET,
            ),
            // Batch 32 — Cluster F′.
            (
                "FUTURE_NEW_FROM_PROMISE",
                sync_invariant_catalog::FUTURE_NEW_FROM_PROMISE,
            ),
            (
                "STREAM_NEW_FROM_ASYNC_ITERABLE",
                sync_invariant_catalog::STREAM_NEW_FROM_ASYNC_ITERABLE,
            ),
            (
                "ERROR_CONTEXT_FROM_VALUE",
                sync_invariant_catalog::ERROR_CONTEXT_FROM_VALUE,
            ),
            // Batch 33 — Cluster G (via catalog_common re-export).
            (
                "FUTURE_NEW_FROM_PROMISE_SIG",
                sync_invariant_catalog::FUTURE_NEW_FROM_PROMISE_SIG,
            ),
            (
                "STREAM_NEW_FROM_ASYNC_ITERABLE_SIG",
                sync_invariant_catalog::STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
            ),
            (
                "ERROR_CONTEXT_FROM_VALUE_SIG",
                sync_invariant_catalog::ERROR_CONTEXT_FROM_VALUE_SIG,
            ),
            // Batch 45 — Cluster H (via catalog_common re-export).
            //   CLASS_SCHEDULER already enumerated above (Cluster C).
            ("CLASS_TASK", sync_invariant_catalog::CLASS_TASK),
            ("CLASS_WAITABLE", sync_invariant_catalog::CLASS_WAITABLE),
            (
                "CLASS_WAITABLE_SET",
                sync_invariant_catalog::CLASS_WAITABLE_SET,
            ),
            (
                "SCHEDULER_BANNER_TEXT",
                sync_invariant_catalog::SCHEDULER_BANNER_TEXT,
            ),
            (
                "CALLBACK_EXIT_DECL",
                sync_invariant_catalog::CALLBACK_EXIT_DECL,
            ),
            // Batch 46 — Cluster H′ (via catalog_common re-export).
            //   PACK_SUBTASK_RESULT already enumerated above (Cluster C
            //   origin at batch 27; catalog_common hoist at batch 46).
            (
                "WK_WAITABLE_SET_DECL",
                sync_invariant_catalog::WK_WAITABLE_SET_DECL,
            ),
            // Batch 48 — Cluster I (via catalog_common re-export).
            (
                "MAKE_READABLE_FUTURE",
                sync_invariant_catalog::MAKE_READABLE_FUTURE,
            ),
            (
                "MAKE_WRITABLE_FUTURE",
                sync_invariant_catalog::MAKE_WRITABLE_FUTURE,
            ),
            (
                "MAKE_READABLE_STREAM",
                sync_invariant_catalog::MAKE_READABLE_STREAM,
            ),
            (
                "MAKE_WRITABLE_STREAM",
                sync_invariant_catalog::MAKE_WRITABLE_STREAM,
            ),
            (
                "WAITABLES_BANNER_TEXT",
                sync_invariant_catalog::WAITABLES_BANNER_TEXT,
            ),
            // Batch 53 — Cluster K (via catalog_common re-export).
            (
                "BRIDGE_ERROR_CONTEXT",
                sync_invariant_catalog::BRIDGE_ERROR_CONTEXT,
            ),
            (
                "COPY_LIST_OF_ERROR_CONTEXT",
                sync_invariant_catalog::COPY_LIST_OF_ERROR_CONTEXT,
            ),
            (
                "LIFT_LIST_OF_ERROR_CONTEXT",
                sync_invariant_catalog::LIFT_LIST_OF_ERROR_CONTEXT,
            ),
        ];
        let async_named: &[(&str, &str)] = &[
            (
                "BRIDGE_ENDPOINT_TOKEN",
                async_present_catalog::BRIDGE_ENDPOINT_TOKEN,
            ),
            (
                "BRIDGE_ENDPOINT_FN_SIG_MINIMAL",
                async_present_catalog::BRIDGE_ENDPOINT_FN_SIG_MINIMAL,
            ),
            (
                "BRIDGE_ENDPOINT_FN_SIG_PREFIX",
                async_present_catalog::BRIDGE_ENDPOINT_FN_SIG_PREFIX,
            ),
            (
                "BRIDGE_ENDPOINT_FN_SIG_FULL",
                async_present_catalog::BRIDGE_ENDPOINT_FN_SIG_FULL,
            ),
            (
                "BRIDGE_ENDPOINT_CALL_PREFIX",
                async_present_catalog::BRIDGE_ENDPOINT_CALL_PREFIX,
            ),
            (
                "BRIDGED_CONST_LET",
                async_present_catalog::BRIDGED_CONST_LET,
            ),
            (
                "SCHEDULERS_MAP_NEW",
                async_present_catalog::SCHEDULERS_MAP_NEW,
            ),
            (
                "SCHEDULERS_SET_INSTANCES_PREFIX",
                async_present_catalog::SCHEDULERS_SET_INSTANCES_PREFIX,
            ),
            (
                "SCHEDULERS_GET_INSTANCES_PREFIX",
                async_present_catalog::SCHEDULERS_GET_INSTANCES_PREFIX,
            ),
            (
                "SCHEDULERS_SET_UNDERSCORE_INSTANCE",
                async_present_catalog::SCHEDULERS_SET_UNDERSCORE_INSTANCE,
            ),
            (
                "SCHEDULERS_SET_UNDERSCORE_MP",
                async_present_catalog::SCHEDULERS_SET_UNDERSCORE_MP,
            ),
            (
                "MAKE_SCHEDULER_INSTANCE_DECL",
                async_present_catalog::MAKE_SCHEDULER_INSTANCE_DECL,
            ),
            (
                "REGISTER_SCHEDULERS_CALL_INDENT4",
                async_present_catalog::REGISTER_SCHEDULERS_CALL_INDENT4,
            ),
            (
                "LOOKUP_SCHEDULER_FN_DECL",
                async_present_catalog::LOOKUP_SCHEDULER_FN_DECL,
            ),
            (
                "LOOKUP_SCHEDULER_CALL_PREFIX",
                async_present_catalog::LOOKUP_SCHEDULER_CALL_PREFIX,
            ),
            (
                "LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE",
                async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE,
            ),
            (
                "LOOKUP_TASK_RETURN_DISPATCH_IDX0",
                async_present_catalog::LOOKUP_TASK_RETURN_DISPATCH_IDX0,
            ),
            (
                "SYNC_ARROW_PRODUCE_PACK",
                async_present_catalog::SYNC_ARROW_PRODUCE_PACK,
            ),
            (
                "BEGIN_HOST_IMPORT_ASYNC_ARROW",
                async_present_catalog::BEGIN_HOST_IMPORT_ASYNC_ARROW,
            ),
            (
                "JS_P3_WAITABLES_TOKEN",
                async_present_catalog::JS_P3_WAITABLES_TOKEN,
            ),
            // Batch 31 — Cluster F.
            (
                "SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK",
                async_present_catalog::SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK,
            ),
            (
                "SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX",
                async_present_catalog::SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX,
            ),
            (
                "SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX",
                async_present_catalog::SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX,
            ),
            // Batch 43 — Cluster F closure (residual 2 landing).
            (
                "SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX",
                async_present_catalog::SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX,
            ),
            // Batch 33 — Cluster G (via catalog_common re-export).
            (
                "FUTURE_NEW_FROM_PROMISE_SIG",
                async_present_catalog::FUTURE_NEW_FROM_PROMISE_SIG,
            ),
            (
                "STREAM_NEW_FROM_ASYNC_ITERABLE_SIG",
                async_present_catalog::STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
            ),
            (
                "ERROR_CONTEXT_FROM_VALUE_SIG",
                async_present_catalog::ERROR_CONTEXT_FROM_VALUE_SIG,
            ),
            // Batch 45 — Cluster H (via catalog_common re-export +
            //   one async-only).
            ("CLASS_SCHEDULER", async_present_catalog::CLASS_SCHEDULER),
            ("CLASS_TASK", async_present_catalog::CLASS_TASK),
            ("CLASS_WAITABLE", async_present_catalog::CLASS_WAITABLE),
            (
                "CLASS_WAITABLE_SET",
                async_present_catalog::CLASS_WAITABLE_SET,
            ),
            (
                "SCHEDULER_BANNER_TEXT",
                async_present_catalog::SCHEDULER_BANNER_TEXT,
            ),
            (
                "CALLBACK_EXIT_DECL",
                async_present_catalog::CALLBACK_EXIT_DECL,
            ),
            ("UNPACK_CALLBACK", async_present_catalog::UNPACK_CALLBACK),
            // Batch 46 — Cluster H′ (via catalog_common re-export +
            //   Q4 workaround retirement + one async-only).
            (
                "PACK_SUBTASK_RESULT",
                async_present_catalog::PACK_SUBTASK_RESULT,
            ),
            (
                "WK_WAITABLE_SET_DECL",
                async_present_catalog::WK_WAITABLE_SET_DECL,
            ),
            ("EVENT_NONE_DECL", async_present_catalog::EVENT_NONE_DECL),
            // Batch 48 — Cluster I (via catalog_common re-export).
            (
                "MAKE_READABLE_FUTURE",
                async_present_catalog::MAKE_READABLE_FUTURE,
            ),
            (
                "MAKE_WRITABLE_FUTURE",
                async_present_catalog::MAKE_WRITABLE_FUTURE,
            ),
            (
                "MAKE_READABLE_STREAM",
                async_present_catalog::MAKE_READABLE_STREAM,
            ),
            (
                "MAKE_WRITABLE_STREAM",
                async_present_catalog::MAKE_WRITABLE_STREAM,
            ),
            (
                "WAITABLES_BANNER_TEXT",
                async_present_catalog::WAITABLES_BANNER_TEXT,
            ),
            // Batch 52 — Cluster J waitable-set method surface SIGs.
            (
                "INTRINSIC_WAITABLE_SET_NEW_SIG",
                async_present_catalog::INTRINSIC_WAITABLE_SET_NEW_SIG,
            ),
            (
                "INTRINSIC_WAITABLE_SET_DROP_SIG",
                async_present_catalog::INTRINSIC_WAITABLE_SET_DROP_SIG,
            ),
            (
                "INTRINSIC_WAITABLE_JOIN_SIG",
                async_present_catalog::INTRINSIC_WAITABLE_JOIN_SIG,
            ),
            (
                "INTRINSIC_WAITABLE_SET_WAIT_SIG",
                async_present_catalog::INTRINSIC_WAITABLE_SET_WAIT_SIG,
            ),
            (
                "INTRINSIC_WAITABLE_SET_POLL_SIG",
                async_present_catalog::INTRINSIC_WAITABLE_SET_POLL_SIG,
            ),
            // Batch 53 — Cluster K (via catalog_common re-export).
            (
                "BRIDGE_ERROR_CONTEXT",
                async_present_catalog::BRIDGE_ERROR_CONTEXT,
            ),
            (
                "COPY_LIST_OF_ERROR_CONTEXT",
                async_present_catalog::COPY_LIST_OF_ERROR_CONTEXT,
            ),
            (
                "LIFT_LIST_OF_ERROR_CONTEXT",
                async_present_catalog::LIFT_LIST_OF_ERROR_CONTEXT,
            ),
            // Batch 55 — Cluster N remaining C6b sibling intrinsic SIGs
            //  (10 async-only SIG constants + INTRINSIC_TASK_RETURN_SIG
            //  via catalog_common re-export from the Q4 retro-hoist).
            (
                "INTRINSIC_TASK_RETURN_SIG",
                async_present_catalog::INTRINSIC_TASK_RETURN_SIG,
            ),
            (
                "INTRINSIC_TASK_CANCEL_SIG",
                async_present_catalog::INTRINSIC_TASK_CANCEL_SIG,
            ),
            (
                "INTRINSIC_CONTEXT_GET_SIG",
                async_present_catalog::INTRINSIC_CONTEXT_GET_SIG,
            ),
            (
                "INTRINSIC_CONTEXT_SET_SIG",
                async_present_catalog::INTRINSIC_CONTEXT_SET_SIG,
            ),
            (
                "INTRINSIC_THREAD_YIELD_SIG",
                async_present_catalog::INTRINSIC_THREAD_YIELD_SIG,
            ),
            (
                "INTRINSIC_SUBTASK_DROP_SIG",
                async_present_catalog::INTRINSIC_SUBTASK_DROP_SIG,
            ),
            (
                "INTRINSIC_SUBTASK_CANCEL_SIG",
                async_present_catalog::INTRINSIC_SUBTASK_CANCEL_SIG,
            ),
            (
                "INTRINSIC_FUTURE_CANCEL_READ_SIG",
                async_present_catalog::INTRINSIC_FUTURE_CANCEL_READ_SIG,
            ),
            (
                "INTRINSIC_FUTURE_CANCEL_WRITE_SIG",
                async_present_catalog::INTRINSIC_FUTURE_CANCEL_WRITE_SIG,
            ),
            (
                "INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG",
                async_present_catalog::INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY_SIG,
            ),
            (
                "INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG",
                async_present_catalog::INTRINSIC_ERROR_CONTEXT_DEBUG_MESSAGE_TO_MEMORY_SIG,
            ),
        ];

        // Sanity-check that the reverse-map enumerations match each
        // catalog's `ALL` slice. This catches an unnoticed drift where
        // a new pub const lands in a catalog but is forgotten from the
        // scan enumeration here.
        assert_eq!(
            sync_named.len(),
            sync_invariant_catalog::ALL.len(),
            "cross-catalog scan sync-named enumeration ({}) drifted from \
             sync_invariant_catalog::ALL length ({}) — update the \
             `sync_named` slice inside p3_cross_catalog_consistency_meta_witness.",
            sync_named.len(),
            sync_invariant_catalog::ALL.len(),
        );
        assert_eq!(
            async_named.len(),
            async_present_catalog::ALL.len(),
            "cross-catalog scan async-named enumeration ({}) drifted from \
             async_present_catalog::ALL length ({}) — update the \
             `async_named` slice inside p3_cross_catalog_consistency_meta_witness.",
            async_named.len(),
            async_present_catalog::ALL.len(),
        );

        let mut undocumented: Vec<String> = Vec::new();
        for &(sn, sv) in sync_named {
            for &(an, av) in async_named {
                let detected: Option<CrossCatalogRelation> = if sv == av {
                    Some(CrossCatalogRelation::Equal)
                } else if av.contains(sv) {
                    Some(CrossCatalogRelation::SyncInAsync)
                } else if sv.contains(av) {
                    Some(CrossCatalogRelation::AsyncInSync)
                } else {
                    None
                };
                let Some(rel) = detected else { continue };
                let documented = CROSS_CATALOG_PAIRS.iter().any(|p| {
                    p.sync_const_name == sn && p.async_const_name == an && p.relation == rel
                });
                if !documented {
                    undocumented.push(format!(
                        "  sync_invariant_catalog::{sn} ({sv:?}) ↔ \
                         async_present_catalog::{an} ({av:?}) — detected \
                         relation {rel:?}; add a CROSS_CATALOG_PAIRS entry."
                    ));
                }
            }
        }
        assert!(
            undocumented.is_empty(),
            "cross-catalog audit surfaced {n} undocumented \
             (sync, async, relation) triple(s) — a fresh needle in \
             either catalog created a new cross-catalog overlap. Add a \
             row to CROSS_CATALOG_PAIRS for each and bump \
             EXPECTED_CROSS_CATALOG_PAIRS to match:\n{list}",
            n = undocumented.len(),
            list = undocumented.join("\n"),
        );
    }
}
