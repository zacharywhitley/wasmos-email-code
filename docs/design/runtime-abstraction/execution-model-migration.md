# Migrating to the WasmOS Execution Model (2026-09-27)

Slice 7 of the execution-model arc. See
`wasmos-execution-model.md` for the model itself; this doc is
the how-to for consumers moving off `Runtime::instantiate` +
`ExecutionContext` onto the new spec builder.

## TL;DR

`Runtime::instantiate` still works. Nothing was deprecated.
The new spec builder is **additive** — consumers migrate at
their own pace, one call site at a time. When you want the
inspection surface (resolution plan, authority graph,
descriptor registry, I13 checker), reach for the builder.

## Before → after

**Before** — the current shape most consumers use:

```rust
use wasmos_runtime_api::{ExecutionContext, Runtime};

let ctx = ExecutionContext::new()
    .with_wasi(wasi_env)
    .with_host_imports(imports)
    .with_limits(limits);

let instance = runtime.instantiate(&compiled, ctx).await?;
```

**After** — same behaviour, spec-builder shape:

```rust
use wasmos_runtime_api::{ExecutionContext, RuntimeExt};

let instance = runtime
    .component(&compiled)
    .wasi(wasi_env)
    .limits(limits)
    .instantiate()
    .await?;
```

`with_host_imports(imports)` doesn't have a direct spec-builder
sibling because the design intentionally splits capability
grants (`.grant(cap)`), service bindings (`.bind(service)`),
and descriptor registration (`.register(desc)`) into separate
verbs. Migrate host_imports usage into whichever of those
three matches best. If none does, the escape hatch is
`spec.context_mut().host_imports = imports` — same result,
same semantics.

## What the new shape gives you

### 1. Inspectable resolution before commit

```rust
let plan = runtime
    .component(&compiled)
    .register(sqlite_descriptor)?
    .resolve()?;

// See what's satisfied + what's still missing.
for binding in plan.bindings() {
    eprintln!("{} → {}", binding.import, binding.provider);
}
assert!(plan.unsatisfied().is_empty(), "missing: {:?}", plan.unsatisfied());

// Only after inspection do we commit.
let instance = plan.instantiate().await?;
```

An unsatisfied import surfaces as a wasmos-level error
BEFORE the adapter's link step, not as an opaque
engine-specific "MissingImport" trap.

### 2. Explicit capability authority

```rust
let spec = runtime
    .component(&compiled)
    .grant(NetworkGrant::for_host("api.example.com:443"))?
    .bind(SqliteService::for_database("patients"))?;

for record in spec.authority_graph().records() {
    match &record.source {
        GrantSource::Declared => println!("declared: {}", record.identity),
        GrantSource::Delegated { parent } => {
            println!("delegated: {} (from {})", record.identity, parent);
        }
    }
}
```

The authority graph is the mechanism invariant I13
(`docs/design/runtime-abstraction/wasmos-execution-model.md`
§Invariant) is checked against.

### 3. Structured resource + task ownership

```rust
use wasmos_runtime_api::{ResourceHierarchy, CancellationTree};

let mut resources = ResourceHierarchy::new();
resources.register_root(db_handle, Some("database"));
resources.register_child(db_handle, conn_handle, Some("connection"))?;
resources.register_child(conn_handle, stmt_handle, Some("statement"))?;

// On shutdown, destroy in the right order.
for key in resources.release_subtree(db_handle) {
    adapter.destroy(key);
}
```

```rust
let mut tasks = CancellationTree::new();
tasks.spawn_root(invocation_id, Some("http-request"));
tasks.spawn_child(invocation_id, db_query_id, Some("sqlite-query"))?;

// Cancel the invocation — the SQLite query picks up
// Propagated { from: invocation_id }.
tasks.cancel(invocation_id);
if tasks.is_cancelled(db_query_id) { /* bail out */ }
```

### 4. I13 mechanical check (test surface)

```rust
use wasmos_execution_model_invariants::{
    check_live_instance, HeldCapability, InstanceCapabilities,
    InvariantI13Verdict,
};

impl InstanceCapabilities for MyInstance {
    fn held_capabilities(&self) -> Vec<HeldCapability> {
        // Walk your adapter's state.
        self.wasi_ctx.preopens_as_capabilities()
    }
}

let verdict = check_live_instance(&instance, &authority_graph);
assert_eq!(verdict, InvariantI13Verdict::Held);
```

## Migration cohort (from 2026-09-27 client-impact survey)

External consumers currently on `Runtime::instantiate`. All
continue working today; migration is opt-in:

| Repo | Crates | What to migrate |
|---|---|---|
| `tegmentum-health-wasm-security` | `thwsp-runtime`, `thwsp-cli`, `thwsp-conformance` | `Runtime::instantiate` call sites → spec builder. Bonus: fingerprint check against `WASMTIME_VERSION`/`ADAPTER_IDENTITY` needs a selector-level equivalent regardless. |
| `ndc-fhir`, `rxnorm` | 1 each | Currently pinned to wasmos rev `ce39bfe3` (pre-landmine-sweep). Bump the git-rev pin AND migrate to `wasmos-runtime-select` + spec builder in one pass. |
| `cornerstone-wasm` | `lodestone-host` | Feature-gated `wasmos-runtime` path — spec builder fits cleanly under the same feature. |
| `cql-wasm` | `cee-terminology-wasmos`, `cql-runtime-wasmos` | Carry the `wasmos-facade-authorized` feature. Spec builder + descriptor registry is a good fit for the WIT-driven capability model these crates already use. |

The survey found **zero external victims** of Path B's
landmine sweep (2026-09-27) and **zero external consumers of
the new spec builder yet**, so the migration is on-demand
rather than coordinated.

## Deprecation policy

`Runtime::instantiate` and `ExecutionContext::with_*` builder
verbs are **NOT deprecated in this arc**. The spec builder is
additive; consumers on the old path see zero warnings.

A future release may soft-deprecate `Runtime::instantiate`
(via `#[deprecated(note = "prefer spec.resolve().instantiate()")]`)
once the migration cohort has moved. That's a separate arc
with its own coordination decision.

## Slice-by-slice reference

- **Slice 1a** — `ExecutionSpec` builder (this doc's Before →
  After example).
- **Slice 1b** — `AuthorityGraph` inspection (this doc's §2).
- **Slice 1c** — `ServiceGrant` + transitive delegation.
- **Slice 1d** — `wasmos-execution-model-invariants` I13
  checker (this doc's §4).
- **Slice 2** — `spec.resolve()` → `ResolutionPlan` inspection
  (this doc's §1).
- **Slice 3** — `ResourceHierarchy` (this doc's §3, first
  example).
- **Slice 4** — `CancellationTree` propagation (this doc's §3,
  second example).
- **Slice 5** — `ServiceDescriptor` + `DescriptorRegistry`
  recursive resolution (this doc's §1 uses it).
- **Slice 6** — `InstanceCapabilities` trait + `check_live_instance`
  (this doc's §4).
- **Slice 7** — this document + the coordination decision to
  NOT deprecate yet.
