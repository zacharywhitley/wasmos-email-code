# ADR 0022 — CM linker sharing: dependency-inverted `LinkerBuilder`

<!-- Renumbered 2026-08-16 from ADR-0021 to close a duplicate-ordinal
     collision with `0021-wasmos-host-capability-authority.md` (that
     ADR predates this one by a day and keeps the 0021 slot). Every
     external reference has been updated in the same commit. See the
     wasm-cm 2026-08-15 structural review §5 for the audit that
     surfaced the collision. -->

- **Status:** Accepted (C.2a, C.2b, C.2c, Slice D landed on native lane; WasmCM-lane dispatch defers to ADR-0010 §Slice D, invariant scaffold-tested)
- **Date:** 2026-08-05
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md` (Layer-1 uniform `wasmos:host/*` — the discipline this ADR must not break),
  `docs/adr/ADR-0010-component-manager-procedures.md` (the CM crate's boundary + rollout that deferred this decision through Slice B and Slice C),
  `docs/adr/ADR-0012-capability-naming-grammar.md` (cap-string grammar the future granted-cap flow will assume — outside this ADR's scope, referenced for terminology),
  `crates/wasmos-component-manager/src/lib.rs` §"Installation pattern" + §"Capability wiring boundary" (the deferral this ADR closes),
  `crates/wasmos-component-manager/src/loader.rs::instantiate_component` (the empty-linker call site that Slice C.2 rewrites),
  `crates/wasmos-component-manager/src/registry.rs::CmStoreState` (the placeholder store-data type this ADR grows),
  `src/lib.rs::add_to_linker` / `caps::host_timers` / `caps::host_http` / `caps::host_websocket` / `caps::host_kv` / `caps::host_invocation` (the Layer-1 registration surface wasmos-runtime already exposes)
- **Related memory:** `wasmos-portability-pillar`

## Context

`wasmos-component-manager` (CM) shipped Slice C with an intentionally
empty linker: `instantiate_component` builds
`wasmtime::component::Linker::<CmStoreState>::new(&engine)` with
nothing registered, and `CmStoreState` is a zero-field unit struct.
Any guest component that imports `wasmos:host/*` (or `wasip2:host/*`,
or anything else the runtime hosts) fails at instantiate time with an
unresolved-import error mapped to `ProcedureError::InvalidArgument`.
Slice B deferred the linker-sharing design; Slice C shipped the drop
chain without unblocking it. Slice C.2 (native lane) and Slice D
(WasmCM lane) both need real capabilities in the linker before they
can drive anything non-trivial.

The reason the deferral has held is the **crate-topology constraint**
called out in `crates/wasmos-component-manager/src/lib.rs`
§"Installation pattern": CM deliberately does **not** depend on
`wasmos-runtime`. The intended arrow is
`wasmos-runtime → wasmos-component-manager` (bootstrap wires the CM
provider into `SqlService`); flipping it would either close the
workspace into a cycle or force the runtime crate to be split.
Meanwhile, every Layer-1 host capability
(`wasmos:host/timers`, `wasmos:host/http`, `wasmos:host/websocket`,
`wasmos:host/kv`, `wasmos:host/invocation-context`, …) lives in
`wasmos-runtime` as an `add_to_linker::<T>(linker, |s: &mut T| &mut
s.host_state)` shape hanging off `HostState`.

Three known options:

- **(A) CM depends on `wasmos-runtime`.** Closes the cycle. Rejected —
  see §Rejected alternatives.
- **(B) Extract the Layer-1 host impls into a shared crate**
  (`wasmos-host-impls`) that both `wasmos-runtime` and
  `wasmos-component-manager` consume. Architectural refactor; largest
  scope. Viable but big.
- **(C) Dependency-inversion via a `LinkerBuilder` trait.** CM accepts
  a builder handle at construction; the bootstrap wires
  `wasmos-runtime`'s `HostState`-based impl. Least invasive.

The unblocked-but-deferred surface (`instantiate_component`'s
`Linker::<CmStoreState>::new` call site) is a single function whose
signature this ADR fixes.

## Decision

**Adopt Option (C).** Introduce a `LinkerBuilder<S>` trait in
`wasmos-component-manager`, make `ComponentManager` parametric on the
store-data type `S` at the type level, and let the bootstrap crate
(`wasmos-runtime` or the top-level embedder) implement
`LinkerBuilder<HostState>` so `add_to_linker` + the existing
`caps::host_*` calls stay right where they are today.

Concretely, the trait and its use site:

```rust
// crates/wasmos-component-manager/src/loader.rs
pub trait LinkerBuilder<S>: Send + Sync + 'static {
    /// Populate `linker` with every capability the ComponentManager's
    /// guest instances are expected to import. Called once per
    /// instantiate; the linker is fresh per call so failures do not
    /// leak partial registrations.
    fn add_to_linker(&self, linker: &mut Linker<S>) -> wasmtime::Result<()>;

    /// Build a fresh S the store will own. Called once per
    /// instantiate so each instance gets an independent host state.
    fn build_store_state(&self) -> S;
}
```

`ComponentManager` grows a type parameter `S`; the empty-state
default constructor (`Default`) wires a `NullLinkerBuilder<()>`
so existing tests that only touch import-free components (the
`wat::parse_str("(component)")` fixture) keep passing without a
bootstrap change. The bootstrap crate wires the real builder:

```rust
// wasmos-runtime bootstrap (sketch)
impl LinkerBuilder<HostState> for RuntimeLinkerBuilder {
    fn add_to_linker(&self, linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
        wasmos_runtime::add_all_to_linker(linker, |s| s)
    }
    fn build_store_state(&self) -> HostState {
        HostState::new(/* ...ctx wiring from the bootstrap... */)
    }
}
let cm = ComponentManager::<HostState>::new_with_linker(cfg, Arc::new(builder))?;
```

`Arc<dyn ProcedureProvider>` erasure still works — the trait object
hides `S`, and only the concrete type inside `Arc::new` needs to know
it.

## Rationale

**Cycle avoidance stays intact.** The trait lives in the CM crate; the
implementation lives in the bootstrap (which is where `HostState` is
already defined). No new arrow into `wasmos-runtime`. The
"Installation pattern" doc block on `lib.rs` grows one more sentence,
not a new dep line.

**No move of existing code.** Every `caps::host_*` fn stays in place.
The Slice C.2 diff on CM shrinks to (a) growing `CmStoreState` /
adding the type parameter, (b) taking the builder handle on
`ComponentManager::new_with_linker`, and (c) calling
`builder.add_to_linker(&mut linker)` inside `instantiate_component`.

**Testability improves, does not regress.** The current empty-linker
tests keep working via `NullLinkerBuilder<()>`; a full-linker
integration test lives in the bootstrap crate (already the natural
home for HostState-consuming tests). The trait itself is trivially
mockable in CM unit tests — a `TestLinkerBuilder` can register a
single fake interface and assert instantiate resolves it.

**Store-type constraint is the load-bearing one.** wasmtime's
`Linker<T>` and `Store<T>` share `T` — you cannot mix a
`Linker<HostState>` with a `Store<CmStoreState>` at instantiate. Any
option that keeps CM's store data pinned to `CmStoreState` while
letting the linker be populated by `HostState`-shaped impls is
non-viable at the wasmtime layer. Option (C)'s answer is to let the
bootstrap pick `S = HostState`; Option (B)'s answer is to introduce a
shared `HostImplState` that both crates embed as a field. Either way
the CM store must own state the builder's registered functions can
project into. Option (C) makes that ownership explicit with one type
parameter; Option (B) hides it inside a shared crate at the cost of a
refactor.

### Pros and cons summary

| | Option A (CM → runtime dep) | Option B (shared `wasmos-host-impls`) | Option C (LinkerBuilder trait) |
|---|---|---|---|
| Cycle-safe | No (breaks discipline) | Yes | Yes |
| Refactor scope | Trivial | Large — new crate, file moves, HostState field split | Small — one trait, one type param |
| CM parametric on state | No | No (fixed `HostImplState`) | Yes (`ComponentManager<S>`) |
| Test story | Full-linker in CM tests | Full-linker in CM tests | Empty-linker in CM tests; full-linker in bootstrap tests |
| Future flexibility | Limited (locks to HostState) | Limited (locks to HostImplState) | Any embedder, any state |

## Consequences

**Slice C.2 (CM side).**
- `CmStoreState` retires; `ComponentManager` grows a type parameter
  `S` bounded `Send + 'static`. `InstanceRecord` and
  `InstantiateResult` become `InstanceRecord<S>` /
  `InstantiateResult<S>`. `Registry` becomes `Registry<S>`.
- `instantiate_component` grows a `&dyn LinkerBuilder<S>` argument;
  builds the linker via `builder.add_to_linker(&mut linker)?`; builds
  the store state via `builder.build_store_state()`.
- `ComponentManager::new_with_linker(cfg, builder)` becomes the
  intended constructor; `ComponentManager::new` / `Default` keep
  working via `NullLinkerBuilder<()>` and a `WARN` log matching the
  audit-sink drift pattern already in `provider.rs`.

**wasmos-runtime side.**
- Add a small `RuntimeLinkerBuilder` struct that closes over whatever
  ctx the bootstrap needs (preopens, KV backend handle, etc.) and
  implements `LinkerBuilder<HostState>` by calling
  `add_all_to_linker` (or a subset thereof).
- Bootstrap swaps `ComponentManager::default()` for
  `ComponentManager::<HostState>::new_with_linker(cfg,
  Arc::new(RuntimeLinkerBuilder::from_bootstrap(&boot)))?`.

**Slice D (WasmCM lane).** The `RuntimeGuest::instantiate_component`
path composes the same way: WasmCM's synthesized guest components go
through `instantiate_component`, so the linker they receive is
whatever the builder registered. No lane-specific fork — Layer-1 caps
work identically on the native and WasmCM lanes because the linker is
built by the same trait impl. This is the discipline ADR-0004 §Rollout
step 3 argues for; this ADR's shape is what makes it fall out
uniformly at the CM boundary.

**Downstream observability.** The audit + metrics wiring already on
`ComponentManager` (ADR-0016) is unaffected — the builder runs before
`load` / `unload` emissions, and its failures surface as
`LoaderError::Instantiate` which maps to the existing
`ProcedureError::InvalidArgument` code path.

## Rollout

- **C.2a — trait + null impl.** Land `LinkerBuilder<S>` in
  `crates/wasmos-component-manager/src/loader.rs`, plus
  `NullLinkerBuilder<S: Default>`. Grow `ComponentManager` to be
  generic on `S`; keep the `S = ()` default constructor. Update
  Slice-C tests accordingly. No behavior change.
- **C.2b — bootstrap wires a first cap.** Land
  `RuntimeLinkerBuilder` in `wasmos-runtime` registering exactly
  `wasmos:host/timers` (the smallest Layer-1 surface — no HTTP client,
  no I/O tables). Bootstrap uses the new constructor. Add a smoke test
  in the bootstrap crate that instantiates a component importing
  `wasmos:host/timers/monotonic-now-nanos` and observes a real call.
- **C.2c — rest of Layer-1.** Register the full `add_all_to_linker`
  set. Verify against the adapter-wasm-cm smoke fixture already in
  wasi-rs.
- **Slice D.** WasmCM lane's `RuntimeGuest::instantiate_component`
  routes through the same `instantiate_component` call, picking up
  the same linker. No lane-specific code needed on this axis.

  *Landed as a scaffold*: `handle_instantiate` in
  `crates/wasmos-component-manager/src/procedures.rs` calls
  `loader::instantiate_component(cm.engine(), compiled,
  cm.linker_builder.as_ref())` unconditionally — no branch on
  `record.lane`. The invariant is locked in by the test
  `procedures::tests::wasm_cm_lane_tag_still_routes_through_linker_builder`
  which loads a component, re-tags its record to `LaneHint::WasmCm`
  via `Registry::find_component_mut`, and asserts a counting
  `LinkerBuilder` was invoked exactly once by the follow-up
  `instantiate` procedure. When ADR-0010 §Slice D adds real
  WasmCM-lane dispatch to `handle_instantiate`, that dispatch MUST
  route through `loader::instantiate_component` (or a sibling that
  also consumes `cm.linker_builder.as_ref()`) or the scaffold test
  regresses — which is the whole point of landing it now, before
  the WasmCM-lane dispatch code exists to bypass it.

## Rejected alternatives

- **Option A — CM depends on `wasmos-runtime`.** Rejected: the
  workspace arrow `wasmos-runtime → wasmos-component-manager` is a
  design invariant (bootstrap installs the provider), and reversing it
  creates a cycle. The CM crate's `lib.rs` calls this out explicitly;
  Option A would silently un-document it.
- **"Let CM be its own runtime with its own host impls."** A fork of
  Layer-1 into the CM crate. Rejected: violates ADR-0004's uniform
  Layer-1 discipline — every host cap gets a second implementation
  that drifts from the wasmos-runtime one. The whole point of
  ADR-0004's Layer 1 is one uniform per-host impl of each primitive.
- **Non-generic Option C** (LinkerBuilder trait, but `CmStoreState`
  stays a concrete non-parametric type). Rejected: wasmtime pins
  `Linker<T>` and `Store<T>` to the same `T`. To keep `CmStoreState`
  concrete while letting an external builder register HostState-shaped
  fns, `CmStoreState` would have to embed `HostState`, which drags the
  wasmos-runtime crate (owner of `HostState`) into CM's Cargo.toml —
  Option A by another name.

## Open questions

- **Should the `LinkerBuilder::add_to_linker` return type carry a
  richer error?** Today it returns `wasmtime::Result<()>`, matching
  the existing `add_to_linker` fns in `wasmos-runtime`. If future
  builders want to distinguish "capability not granted" from
  "wasmtime rejected the registration", we may need a
  `LinkerBuildError` enum. Punt to Slice C.2c.
- **Does `build_store_state` need `&mut self` or an
  `InvocationContext`?** The Layer-1 host impls today take a plain
  `HostState` built at bootstrap. Once ADR-0018 (invocation-context)
  wiring flows through instantiate, the builder may need per-instance
  input (principal, grants, correlation id). Recommended shape:
  `build_store_state(&self, ctx: &InvocationContext) -> S`. Leaving
  this for Slice C.2b once the first real cap is wired and the
  concrete need is visible.
- **Backwards compatibility of `ComponentManager::default()`.** The
  Default impl is used by tests all through the workspace; going
  generic means `ComponentManager::default()` still needs a chosen
  `S`. Proposed: `ComponentManager<()>::default()` stays the default,
  and any test that needs a full linker asks for it explicitly. Worth
  a spot-check against the S7-cap tests in `provider.rs` that
  currently instantiate via `ComponentManager::default()` — none of
  them require host caps today.
- **`Send + Sync + 'static` bound on `LinkerBuilder`.** The Mutex on
  `ComponentManager.state` already forces `Send`; `Sync` is required
  by `Arc<dyn LinkerBuilder<S>>`. Both are met by the natural impl
  (`RuntimeLinkerBuilder` is a plain struct of `Arc`s and configs).
  Flagged in case a future impl wants to embed a `!Sync` handle —
  would need an interior-mutability wrapper.
- **Option B remains on the table as a follow-up refactor.** If the
  generic-`S` surface turns out to leak into too many downstream
  crates (a real risk: `wasmos-workflow-substrate`, the sql projection
  wrappers, and future §17 providers may all end up parametric on
  `S`), the escape hatch is to extract `HostImplState` into
  `wasmos-host-impls` and pin `ComponentManager` to that concrete
  type. This ADR does not close that door; it defers the decision
  until the generic-surface pain is measured, not hypothesized.
