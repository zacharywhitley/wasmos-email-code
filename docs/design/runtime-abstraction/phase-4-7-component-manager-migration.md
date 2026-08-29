# Phase 4.7 — `wasmos-component-manager` migration: design

## Landed 2026-08-28 — Phase 4.7.b picked Option 3 (reclassify)

After the design co-visit with ADR-0022 §Decision, the three
options in this note were re-evaluated in light of two findings
the original design draft undersold:

1. **ADR-0022's Option C is a wasmtime-specific commitment** —
   the `LinkerBuilder<S>` trait exists precisely because wasmtime's
   `Linker<T>` and `Store<T>` share `T` at instantiate. It is not
   incidental coupling; it is the ADR's central design decision.
2. **The abstraction's `HostImports`/`HostCall` shape is
   fundamentally different** — state lives inside the
   `Arc<dyn HostCall>` (closed over), not inside a `Store<S>`
   (projected via `&mut S`). Rewriting to `HostCall` loses the
   cross-interface shared-state coherence ADR-0022 chose.

**Decision:** Option 3 (reclassify to `ADAPTER_ALLOWLIST`) as
Phase 4.7.b's landing. Options 1 (rewrite) and 2 (additive) are
now formally deferred to a hypothetical Phase 4.7.c gated on a
concrete non-wasmtime CM consumer.

**Escape hatch trigger:** a real embedder — WAMR, browser,
out-of-repo — that wants to run `wasmos-component-manager`
against `wasmos-runtime-api` rather than wasmtime directly. Until
that trigger fires, the CM stays wasmtime-native by design, same
shape as the other four `ADAPTER_ALLOWLIST` eligibility
categories (adapter, architectural infrastructure, native
satisfier, runtime host). ADR-0022's own §Open questions
"Option B remains on the table" note frames the follow-up as
gated on measured pain, not hypothesized — which is what
Phase 4.7.b honours.

Sections below preserved unchanged as the original design
narrative + as reference for Phase 4.7.c should the trigger
fire. The two axes / three options analysis remains a valid
starting point.

---



**Status:** design landed 2026-08-28; execution deferred to Phase 4.7.a with the decisions below already made.
**Preceded by:** [Phase 4.3 SqlService extraction design](./phase-4-3-sql-service-extraction.md), [Phase 4.2 transitive-consumer inventory](./inventory-phase-4-transitive-consumers.md).

## The crate

`crates/wasmos-component-manager` — Slice C of ADR-0010, publishing seven `wasmos.components.*` administrative procedures as a native Rust `ProcedureProvider`. Owns the compiled `wasmtime::component::Component` per registry entry and a live `wasmtime::Store` per running instance. Public API also exposes a `LinkerBuilder<S>` trait for cap-string→linker-fn wiring (ADR-0022 §Decision).

## Wasmtime coupling shape

54 references across 10 source files (from `grep -c 'wasmtime::'`):

| File | Refs | Role |
|---|---|---|
| `registry.rs` | 19 | Stores `wasmtime::component::Component`, live `wasmtime::Store`, `Instance` handles. |
| `provider.rs` | 12 | Owns the manager's private `wasmtime::Engine`. |
| `loader.rs` | 12 | Public API: `LinkerBuilder<S>` trait, `LaneDispatcher<S>`, `CompiledComponent`, `WasmCmInstance`. |
| `procedures/tests.rs` | 3 | Tests instantiate a wasmtime linker directly. |
| `lib.rs` | 3 | Module wiring + a few re-exports. |
| `procedures/{mod,start,instance,component}.rs` | 4 | Small refs each — call sites for loader/registry. |
| `projections.rs` | 1 | One small ref. |

Also: `crates/wasmos-component-manager/Cargo.toml` has both a **production** `wasmtime = { workspace = true, features = ["component-model-bytes"] }` dep AND a **dev-dep** on `wasmos-runtime` (for the SqlService-flavoured integration tests).

## Two migration axes

Each of the crate's wasmtime touches falls into one of two categories, with different disposition options:

### Axis 1 — Internal storage + engine lifecycle

The crate owns a `wasmtime::Engine`, holds `wasmtime::component::Component` values, opens `wasmtime::Store`s, and drives `Instance` handles. All of this can migrate to the abstraction 1:1:

| Current | Portable equivalent |
|---|---|
| `wasmtime::Engine` field on `ComponentManager` | `SelectedRuntime` (from `wasmos-runtime-select`) — or an `Arc<dyn Runtime>` |
| `wasmtime::component::Component` on registry | `wasmos_runtime_api::CompiledComponent` |
| `wasmtime::Store<CmStoreState>` per instance | Delegated inside `wasmos_runtime_api::Instance` (opaque) |
| `wasmtime::component::Instance` | The `Instance` handle itself |
| `Component::from_binary(&engine, bytes)` | `runtime.compile_component(ComponentSource::Bytes { … })` |
| `Linker::new(&engine).instantiate(&mut store, &c)` | `runtime.instantiate(&component, ExecutionContext { … })` |
| Test `Engine::new(&Config::new())` | `SelectedRuntime::new(RuntimeConfig::default())` |

Value marshalling for `execute()` procedures uses `wasmtime::component::Val` today; the abstraction already provides `wasmos_runtime_api::Value` (Phase 4-preflight) with a 1:1 mapping.

**Zero net API loss.** The abstraction has every operation the crate uses today.

### Axis 2 — The `LinkerBuilder<S>` trait (public API)

This is the harder half. The trait shape today (from `crates/wasmos-component-manager/src/loader.rs:86-...`):

```rust
pub trait LinkerBuilder<S>: Send + Sync + 'static {
    fn add_to_linker(&self, linker: &mut Linker<S>) -> wasmtime::Result<()>;
    fn add_to_linker_scoped(
        &self, linker: &mut Linker<S>, allowed_caps: &[String],
    ) -> wasmtime::Result<()> { … }
}
```

Both methods take `&mut wasmtime::component::Linker<S>` — a wasmtime type — and return `wasmtime::Result`. Every downstream implementor of the trait names those types in its `impl` block. The workspace has one production `LinkerBuilder` impl in this workspace (`RuntimeLinkerBuilder<HostState>` in `wasmos-runtime` per the ADR-0022 §Decision reference), plus the crate's own `NullLinkerBuilder<S>` stub.

The abstraction's equivalent is `HostImports::register(iface_name: &str, handler: Arc<dyn HostCall>)` from Phase 4-unblocker. That's a *different shape*:
- Registration is per-WIT-interface (not per-linker mutation).
- Handler is an object, not a fn pointer against a mutable linker.
- Scoping (`add_to_linker_scoped`'s `allowed_caps` filter) is not directly modelled.

## Execution-time discovery — Axis 1 is entangled with Axis 2

The design section below (written on 2026-08-28 before execution) treats Axis 1 as a mechanical internal refactor. Attempting execution the same day found that not to be true for the loader/provider surfaces:

```rust
// crates/wasmos-component-manager/src/loader.rs (public API):
pub fn instantiate_component<S: Send + 'static>(
    engine: &Engine,                     // <-- wasmtime::Engine
    compiled: &Component,                // <-- wasmtime::component::Component
    builder: &dyn LinkerBuilder<S>,
) -> Result<InstantiateResult<S>, LoaderError> {
    let mut linker: Linker<S> = Linker::new(engine);           // needs Engine
    builder.add_to_linker(&mut linker)?;                       // Axis 2 trait
    let mut store = Store::new(engine, …);                     // needs Engine
    let instance = linker.instantiate(&mut store, compiled)?;  // needs Linker + Store
    …
}
```

The `wasmtime::Engine` isn't just an internal type on the manager — it's what constructs the `wasmtime::component::Linker<S>` the Axis 2 trait writes into. Every call site of `LinkerBuilder::add_to_linker` needs a wasmtime Linker, which needs a wasmtime Engine. Swapping the internal Engine for `SelectedRuntime` breaks that pathway.

**Consequence:** Axis 1's provider.rs + loader.rs surfaces cannot migrate without Axis 2. Only the truly-independent Axis 1 subsets remain in Phase 4.7.a:

- **Test dev-dep hygiene** (Cargo.toml `wasmos-runtime` dev-dep → `wasmos-sql` for the two `component_manager_{projections,sql}.rs` tests). Same shape as Phase 4.4 cap-authority migration. Independent of Axis 2.
- **Doc-comment cleanup** in registry.rs Debug prints (`"<wasmtime::component::Component>"` → cleaner labels). Cosmetic.

Everything else in Axis 1 — the Engine field on `ComponentManager`, the internal Component/Store storage on registry, the loader's `instantiate_component` public fn — waits on Axis 2 to decide the fate of `LinkerBuilder<S>`. Only after Axis 2 lands can Axis 1 execute meaningfully; the two are one decision now, not two.

**Revised phasing:**

- **Phase 4.7.a (tractable, this landing)** — test dev-dep hygiene + doc-comment cleanup only.
- **Phase 4.7.b (deferred)** — the joint Axis 1 + Axis 2 landing. Pick between:
    1. **Rewrite `LinkerBuilder<S>` against `HostImports`.** Simultaneously replaces Engine/Linker/Store internals with abstraction equivalents (since the new trait no longer needs a wasmtime Linker to write into). Drains the crate from `MIGRATION_EXCEPTIONS`.
    2. **Additive portable trait**. Adds a `PortableLinkerBuilder` (against `HostImports`) alongside the wasmtime one. `ComponentManager` accepts either at builder-time. Wasmtime path stays wasmtime-typed internally; portable path stays abstraction-typed. Doesn't drain (wasmtime path still there).
    3. **Reclassify** the crate as a wasmtime-native component manager (ADR §17 escape hatch pattern). Moves to `ADAPTER_ALLOWLIST`. Drains.

Option 3 is the smallest, drains immediately, and is architecturally honest given ADR-0022 §Decision. Option 1 is the biggest architectural win but the largest cross-repo coordination burden. Option 2 is a middle-ground compromise. ADR-0022 §Decision co-visit still needs to pick.

---

## Original design (pre-execution) — Axis 1 first, Axis 2 as a follow-up

**Phase 4.7.a executes Axis 1 only.** Migrate every internal use of `wasmtime::*` in registry.rs, provider.rs, loader.rs internals, procedures/*.rs, and tests.rs to the abstraction. Leave the `LinkerBuilder<S>` public trait's wasmtime signature in place for now — it stays a public API surface that consumers coordinate on out-of-band with the abstraction.

Rationale:

- Axis 1 is mechanical + reversible. Consumers of `ComponentManager::compile()` / `::start()` see no signature change (the internal Component/Store/Engine become `wasmos_runtime_api::CompiledComponent`/opaque `Instance`/`SelectedRuntime` behind the scenes).
- Axis 2 is an API-breaking change for `LinkerBuilder<S>` consumers (the workspace has `RuntimeLinkerBuilder<HostState>` in wasmos-runtime; downstream repos may have their own). Requires coordinated cross-repo migration + a new trait shape.
- The Axis 1 landing does NOT drain `wasmos-component-manager` from `MIGRATION_EXCEPTIONS` because the crate's `Cargo.toml` still lists `wasmtime` for the Axis 2 `Linker<S>` type in the public API. The drain lands in Phase 4.7.b (Axis 2 execution) after downstream `LinkerBuilder` impls migrate.

Landing in two commits keeps the change reviewable and preserves the ADR-0022 §Decision surface until a coordinated Axis 2 migration lands.

## Phase 4.7.a execution scope

Files to touch:

- `crates/wasmos-component-manager/src/registry.rs` (19 refs) — swap `Component`/`Store`/`Engine` fields for their portable equivalents. Keep the `Debug` impl's `<wasmtime::component::Component>` string as `<wasmos_runtime_api::CompiledComponent>`.
- `crates/wasmos-component-manager/src/provider.rs` (12 refs) — swap the internal `wasmtime::Engine` field for `Arc<SelectedRuntime>` (or, more cleanly, `Arc<dyn Runtime>` — decided at 4.7.a landing time based on how the `ComponentManager::builder()` shape reads).
- `crates/wasmos-component-manager/src/loader.rs` (12 refs, internal only — leave the `LinkerBuilder<S>` public trait alone) — internal `Component::from_binary` → `runtime.compile_component`; `Store::new` and `Linker::instantiate` → `runtime.instantiate`.
- `crates/wasmos-component-manager/src/procedures/*.rs` (5 refs across 4 files) — trivial per-site edits following the loader/registry changes.
- `crates/wasmos-component-manager/src/procedures/tests.rs` (3 refs) — construct a `SelectedRuntime` via `RuntimeConfig::default()` in the test setup fns.
- `crates/wasmos-component-manager/src/projections.rs` (1 ref) — one small edit.
- `crates/wasmos-component-manager/src/lib.rs` (3 refs) — module wiring; may not need touching.

Cargo.toml stays with `wasmtime = …` for now (Axis 2 keeps it live). Adds `wasmos-runtime-select = { workspace = true }` and `wasmos-runtime-api = { workspace = true }`.

### Test-dev-dep hygiene as a sub-step

While at it: `crates/wasmos-component-manager/Cargo.toml` has a `[dev-dependencies]` `wasmos-runtime = { path = "../.." }` for the two SqlService-flavoured integration tests. Same shape as the Phase 4.4 cap-authority migration. Sub-step: swap dev-dep to `wasmos-sql`; update `use wasmos_runtime::sql::SqlService` → `use wasmos_sql::SqlService`; update `wasmos_runtime::projections::Value::*` match patterns → `wasmos_sql_types::Value::*`. Doesn't drain (Cargo.toml still has production `wasmtime`), but reduces test-side coupling and matches the workspace-wide pattern established by Phase 4.3.a + 4.4.

## Phase 4.7.b — Axis 2 (deferred)

Post-Axis-1, the remaining wasmtime coupling in the crate's public API is:

- `LinkerBuilder<S>::add_to_linker(&mut wasmtime::component::Linker<S>)` and its `_scoped` sibling.
- The `S` state type on `Linker<S>` — implementors pick their own store-data shape.

Migration options for Phase 4.7.b:

- **Rewrite `LinkerBuilder<S>` against `HostImports`.** The trait becomes `LinkerBuilder: Send + Sync + 'static` with `fn install(&self, imports: &mut HostImports)`. Every current impl produces an equivalent `impl HostCall`+register set. Loses the direct `Linker<S>` state-data mutation shape (implementers with in-flight state binding move to `HostCall` closures over shared `Arc<...>`).
- **Additive trait**. Add a new `PortableLinkerBuilder` (against `HostImports`) alongside the wasmtime one. `ComponentManager` accepts either at builder-time. Wasmos-runtime's `RuntimeLinkerBuilder<HostState>` migrates on its own schedule; other consumers stay on the wasmtime shape indefinitely (never coerced).
- **Reclassify to `ADAPTER_ALLOWLIST`.** If the wasmtime-native `LinkerBuilder<S>` shape is architecturally load-bearing (per ADR-0022), the crate itself is a wasmtime-native component manager and belongs on the allowlist alongside `host-wamr`, `wasmos-artifact-service-host`, `wasmos-daemon`. A separate abstraction-shaped component manager crate could exist alongside.

**Deferred to Phase 4.7.b landing time.** ADR-0022 §Decision needs a co-visit before choosing; a decision that leaves the current `LinkerBuilder<S>` shape untouched is a legitimate outcome given ADR-0010's Slice-C scoping.

## Drain effect

Neither Phase 4.7.a nor 4.7.b changes `MIGRATION_EXCEPTIONS` on its own:

- 4.7.a: internal refactor. Crate still lists `wasmtime` in Cargo.toml for the Axis 2 public trait.
- 4.7.b:
  - If "rewrite" or "additive" → the crate keeps `wasmtime` (Axis 2 trait signature) or drops it (rewrite drops the old trait signature) — deferred call.
  - If "reclassify" → `wasmos-component-manager` moves from `MIGRATION_EXCEPTIONS` to `ADAPTER_ALLOWLIST` immediately. Count 3 → 2.

## What this design deliberately does NOT do

- Not the extraction of `ComponentManager` public API from wasmtime types. That's Axis 2's job in 4.7.b.
- Not the migration of downstream `LinkerBuilder<S>` impls. Coordinated cross-repo work; consumers coordinate on their own schedule.
- Not a rewrite of the `Extension`/`LaneDispatcher` types — those already use `LinkerBuilder<S>` internally, so they inherit whatever 4.7.b decides.

## Verification target for Phase 4.7.a

- `cargo test -p wasmos-component-manager`: all pass (internal refactor).
- `cargo test -p wasmos-runtime-dep-check`: 22 pass. `MIGRATION_EXCEPTIONS` unchanged (still 3).
- `cargo run --bin scan -p wasmos-runtime-dep-check`: observed consumers unchanged (still 10) — the crate remains a consumer via the Axis 2 API surface even after Axis 1 lands.
- `cargo check --workspace`: green.
- Zero new wasmtime references in the crate's internal file bodies (public trait signatures excepted); enforced by the ADR-0029 §27 API scanner if a config exists to steer it, or by manual grep.

## Verification for this design commit

Docs-only landing. `cargo test -p wasmos-runtime-dep-check`: 22 pass (unchanged).
