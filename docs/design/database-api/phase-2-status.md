# Phase 2 — runtime substrate: Service trait + registry

**Status:** LANDED 2026-09-25.

**Charter (per Phase 1 recommendation):** land the `Service` trait + a service registry + a per-context install method — no `Runtime` trait changes, no adapter changes, no SQLite/DuckDB code. Tight scope; the falsification test is that the trait composes with the existing `HostImports` pipeline without requiring anything else to move.

## What landed

`wasmos-runtime-api::services` (new module):

```rust
pub trait Service: Send + Sync + 'static {
    /// WIT interface names this service provides
    /// (e.g. `wasmos:sqlite/session@1.0.0`). Informational today;
    /// used by future import-inspection dispatch.
    fn interfaces(&self) -> Vec<String>;

    /// Install this service's host-call handlers into `ctx`.
    /// Typically rebuilds `ctx.host_imports` by registering an
    /// `Arc<dyn HostCall>` under each interface name.
    fn bind(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()>;
}

pub struct ServiceRegistry {
    // ...
}

impl ServiceRegistry {
    pub fn new() -> Self;
    pub fn register<S: Service>(mut self, service: S) -> Self;
    pub fn register_arc(mut self, service: Arc<dyn Service>) -> Self;
    pub fn bind_all(&self, ctx: &mut ExecutionContext) -> RuntimeResult<()>;
    // + len / is_empty / iter
}
```

`wasmos-runtime-api::ExecutionContext::with_services`:

```rust
pub fn with_services(
    mut self,
    registry: &ServiceRegistry,
) -> RuntimeResult<Self> {
    registry.bind_all(&mut self)?;
    Ok(self)
}
```

Public re-exports:

```rust
pub use services::{Service, ServiceRegistry};
```

## What this gives consumers

Before:

```rust
let host_imports = HostImports::new()
    .register("iface:one", handler_one)
    .register("iface:two", handler_two)
    .register("iface:three", handler_three);
let ctx = ExecutionContext::new()
    .with_host_imports(host_imports)
    .with_consumer_state(state);
```

After:

```rust
let registry = ServiceRegistry::new()
    .register(ServiceOne::new(...))
    .register(ServiceTwo::new(...))
    .register(ServiceThree::new(...));

let ctx = ExecutionContext::new()
    .with_services(&registry)?
    .with_consumer_state(state);
```

The `HostImports` composite construction disappears from consumer sight; each service knows its own interface(s) and installs itself. The registry is `Clone` (services are `Arc`-shared) so consumers can hold one at process scope and reuse it across every instantiate.

## Design invariants held

- **§2.1 (Wasmtime is an implementation detail).** The `Service` trait mentions zero Wasmtime types. `bind()` sees `&mut ExecutionContext` — the wasmos-native shape.
- **§2.4 (Host and guest APIs express WasmOS concepts).** Consumers now name a `Service` rather than a `HostImports` composite; the WasmOS concept `Service` replaces the mechanical concept "which interfaces do I register under which names".
- **§39 invariant 1 (WasmOS consumers never depend directly on Wasmtime).** Preserved — no adapter or engine reference in the new module.
- **§9 invariant (no SQLite- or DuckDB-specific runtime primitive without evidence).** Held: this module carries zero database-shaped surface. `wasmos:data` / `wasmos:sqlite` / `wasmos:duckdb` land in Phases 3-5.

## What Phase 2 deliberately doesn't do

- **No `Runtime::register_service`.** Service state lives per-`ServiceRegistry`, and registries pass through `ExecutionContext::with_services`. Adding a runtime-level registry can happen when a real consumer needs one (design §7 anticipates it; today's shape is enough for Phase 3+ to build on).
- **No import-inspection.** Every registered service's `bind()` fires unconditionally on every instantiate. The underlying `install_stateless_host_call` bridges already no-op for interfaces the component doesn't import, so an unused service is harmless.
- **No `services: ServiceState` slot on `ExecutionContext`** (design §29). The current shape treats services as compile-time collaborators — they install once during `with_services()` and then live inside the resulting `HostImports`. A dedicated slot only becomes necessary when services need to observe runtime events beyond bind (e.g. instance-drop hooks, per-turn callbacks) — no such consumer exists yet.
- **No existing consumer migration.** The `MemoryObjectStore` / `MemoryDiskStore` / girder host-imports composite consumers still use their pre-Service-trait `install_on(HostImports)` shape. Migrating them is straightforward (each needs `impl Service` + a two-line `bind()`) but out of scope for Phase 2 — that would balloon into "migrate every install_on caller", which the design explicitly warns against (§37 "do not allow this project to become another infrastructure expansion campaign").

## Falsification

**Success criterion from `design.md` §33 Phase 2:** "a simple component can be instantiated with a WasmOS service without application code touching `Store` or `Linker`."

**Evidence:**

1. `wasmos-runtime-api::services::tests` — 5 unit tests, all green:
    - `registry_starts_empty`
    - `register_adds_service`
    - `bind_all_fires_every_service_in_registration_order`
    - `bind_error_short_circuits` (proves registry error-propagation semantic)
    - `service_installs_handler_into_host_imports` — a `Service` impl installs a real `HostCall` handler; after `registry.bind_all(&mut ctx)`, `ctx.host_imports.get(iface).is_some()` — no consumer-side `HostImports` composition.

2. Full test suites still green:
    - `wasmos-runtime-api`: **369/369**
    - `girder-runtime + girder-wasmtime`: **74/74** (unchanged — the addition is additive)

3. Consumer-side shape: the `with_services(&registry)` builder returns `RuntimeResult<Self>` (services may legitimately fail to bind — e.g. capability check, missing config); the rest of the `ExecutionContext` builder chain preserves the fluent shape.

## Ergonomics note surfaced during landing

`Service::bind(&self, ...)` takes `&self` receiver, but installing a `HostCall` handler requires `Arc<dyn HostCall>`. Impls that want to be BOTH the `Service` AND the `HostCall` (the common shape — e.g. `MemoryObjectStore`) must therefore either:

1. Be `Clone` (Arc-back their state so cloning is a shallow ref-bump), and `bind` does `Arc::new(self.clone()) as Arc<dyn HostCall>`.
2. Split the two roles: a `Service` type that holds `Arc<Inner>` and constructs an `Arc<Handler>` inside `bind()`, where `Handler` implements `HostCall` and shares the same `Arc<Inner>`.

Both are ergonomic. The trait doesn't force one shape — impls pick per their state model.

The alternative — making `bind` take `self: Arc<Self>` — would be nicer for single-type impls but breaks trait-object dispatch (`Self: Sized` requirement excludes `dyn Service`), which `ServiceRegistry` needs. Deliberate tradeoff.

## What Phase 3 has to build

Phase 3 (`wasmos:data`) can start immediately. It requires no further runtime substrate changes: `Service` + `ServiceRegistry` are enough for a `WasmosDataService` (or per-engine `WasmosSqliteService` / `WasmosDuckdbService`) to install its host-imports into an `ExecutionContext`.

Concretely:

1. Author `wit/deps/wasmos-data/data.wit` package (design §9-13, §17): value / column / schema / column-data / batch / result-set / database-error.
2. Author a `wasmos-data` Rust crate mirroring the WIT types, matching design §38's `wasmos/crates/data/` slot.
3. Round-trip conformance tests across a component boundary — the design §34 conformance suite, minus SQL-specific scenarios.

Blocked-on-Phase-3 items: Phase 4 (`wasmos:sqlite` migration off `sqlink:wasm` namespace) and Phase 5 (the falsification step where DuckDB either fits `wasmos:data` or exposes the SQLite-shape bias).
