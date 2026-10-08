# Component instantiation + linking contract

**Scope.** The state machine implemented by
`wasm-cm/crates/wasmcm-runtime::Runtime::instantiate_with_imports`.
Covers import resolution, type compatibility, dependency readiness,
export publication, and failure cleanup. Does **not** cover canonical
ABI value conversion (that is Phase 3's contract) or cross-component
async invocation (deferred, see §Known limitations).

**Observation envelope.** `contracts/observations.md`. Instantiation
emits `Call(instantiate, component)` on invocation, `Return(instance)`
on success, `Trap(UnsatisfiedImport | ImportedExportMissing |
TypeMismatch | Unsupported)` on failure, and a sequence of internal
state transitions that may or may not be observable per the operation.

**Specification.** `tla/ComponentInstantiation.tla`.

**Manifest.** `manifests/component-instantiation.yaml`.

## 1. Implementation surface

```text
wasm-cm/crates/wasmcm-runtime/src/runtime_impl.rs
  Runtime::instantiate(component)
  Runtime::instantiate_with_imports(component, imports)

  Errors (wasmcm-runtime/src/error.rs):
    - UnsatisfiedImport      — missing import in `imports` map
    - ImportedExportMissing  — supplied instance lacks expected export
    - TypeMismatch           — import type / resolved type disagree
    - Unsupported            — out-of-scope construct
    - Engine                 — adapter-layer failure
    - Reentrancy             — host called back into instantiate itself
```

The linker crate (`wasmcm-linker`) is a stub as of M7. Linking logic
lives inside `wasmcm-runtime`'s `instantiate_with_imports` path.

## 2. Abstract state

The model abstracts the implementation into five observable component
phases:

```text
Declared     — the Component value exists; nothing has been resolved
Resolved     — every import name has a matching supplier
Allocated    — host resources (resource tables, etc) minted
Initialized  — instance body has run its initializer sequence
Ready        — exports are published and callable
Failed       — any earlier phase surfaced an error; cleanup done
```

**Abstraction mapping.** The Rust implementation does not emit a
discrete "Resolved" state separately from "Allocated" — the model
teases them apart so the property that resolution precedes allocation
is independently expressible. The implementation observes this
ordering by control flow; the model observes it by invariant.

Imports:

```text
Declared     — Component.imports lists this name + type
Supplied     — imports map contains this name
Resolved     — the supplied instance's exports match the import type
```

Exports:

```text
Latent       — declared in the component but not yet published
Published    — Ready instance exposes the export name
```

## 3. Transitions

| Model transition           | Rust mapping                                     | Trap kinds                           |
| -------------------------- | ------------------------------------------------ | ------------------------------------ |
| `DeclareComponent`         | `Component::parse` elsewhere; model-level pre    | —                                    |
| `SupplyImport`             | caller fills `imports` map before `instantiate_` | —                                    |
| `ResolveImport`            | `validate_imports` pass inside `instantiate_`    | `UnsatisfiedImport`                  |
| `ValidateType`             | type-compatibility pass against supplied inst    | `ImportedExportMissing`, `TypeMismatch` |
| `AllocateInstance`         | resource-table + runtime-instance mint           | `Unsupported`, `Engine`              |
| `InitializeInstance`       | run initializer canon-lower chain                | `Unsupported`, `Engine`              |
| `PublishExport`            | bind the export onto the published RuntimeInstance | —                                  |
| `CompleteInstantiation`    | return `Ok(RuntimeInstance)`                     | —                                    |
| `FailInstantiation`        | return `Err(RuntimeError)`                       | — (the failure is the observation)   |
| `CleanupFailedInstance`    | drop partially-built instance state              | —                                    |

Not modeled in this iteration:

- Nested component instantiation (`component.imports` can itself
  carry a component-typed import). Modeled as flat imports; a nested
  component is a separate top-level `Declared` state.
- Reentrancy during initialization. Rust surfaces `Reentrancy`; the
  model forbids a `BeginInstantiate` while another is in progress
  via a `pending_instantiate` guard.
- Async instantiation. `instantiate_with_imports` is synchronous;
  async-side instantiation lands with Phase 5 (deferred).

## 4. Invariants

**I1 — DependencyReadiness.** No action may read an export of a
component instance that is not `Ready`.

```tla
DependencyReadiness ==
  \A i \in Instances :
    (\E e \in Exports : exportFrom[e] = i /\ exportState[e] = "published")
      => instanceState[i] = "ready"
```

**I2 — ImportCompatibility.** Every `Resolved` import names a supplier
whose published exports include the expected name with a compatible
type.

```tla
ImportCompatibility ==
  \A im \in Imports :
    importState[im] = "resolved" =>
      \E e \in Exports :
        /\ importSupplier[im] = exportFrom[e]
        /\ importName[im] = exportName[e]
        /\ exportState[e] = "published"
        /\ typeCompatible(importType[im], exportType[e])
```

**I3 — NoPartialPublish.** A component in `Failed` state exposes
no exports as published.

```tla
NoPartialPublish ==
  \A i \in Instances :
    instanceState[i] = "failed" =>
      \A e \in Exports :
        exportFrom[e] = i => exportState[e] = "latent"
```

**I4 — DeterministicResolution.** Given identical declared imports
and identical supplier map, two independent instantiations resolve
each import to the same supplier.

Expressed structurally: the model tracks resolution as a function
`importSupplier[im]` rather than a nondeterministic relation.
Nondeterminism between runs is not modeled; the invariant is enforced
by the state shape.

**I5 — NoCycle.** The import-supplier graph is acyclic across live
instances. Component Model does not currently support cyclic
instantiation; a cycle is an `Unsupported` trap at
`ValidateType` time.

```tla
NoCycle == \A i \in Instances : i \notin TransitiveSuppliers(i)
```

**I6 — FailureCleanup.** No `Failed` instance holds host resources
beyond its failure point.

```tla
FailureCleanup ==
  \A i \in Instances :
    instanceState[i] = "failed" =>
      \A r \in HostResources : resourceOwner[r] # i
```

## 5. Assumptions

1. **Finite universe.** `Components`, `Instances`, `Imports`,
   `Exports` are small finite sets at model-check time. See the
   three cfg tiers.
2. **No async.** Instantiation is modeled synchronously; the
   async-instantiate seam lives in Phase 5.
3. **No nested components in imports.** A `component.imports[x]` of
   component type is treated as a flat import of an opaque instance.
   Nested-component modeling lands when the implementation grows
   support beyond M7.
4. **Type compatibility is a model function.** The TLA+ model
   abstracts `typeCompatible/2` as an oracle; the Rust replay layer
   drives real type-compatibility checks against the actual IR.
5. **Scheduler fairness is a model constant.** Liveness properties
   assume a weakly fair scheduler for every enabled instantiation.

## 6. Verification tiers

| Tier     | Components | Instances | Imports | Exports | Intended use           |
| -------- | ---------- | --------- | ------- | ------- | ---------------------- |
| `small`  | 2          | 2         | 2       | 2       | PR verification        |
| `medium` | 3          | 3         | 3       | 3       | CI standard            |
| `stress` | 4          | 4         | 4       | 4       | Nightly / release      |

## 7. Known limitations

- The TLA+ model does not yet drive the Rust runtime through replay.
  cm-verification's `replay::instantiation` adapter is an abstract
  Rust state machine that mirrors the TLA+ semantics textually; a
  future Phase 2.5 slice wires real `wasmcm_runtime::Runtime`
  instantiation against compiled .wasm fixtures.
- Reentrant host callbacks during initialization are a future
  extension.
- Nested async instantiation lands with Phase 5 (deferred).
- The differential oracle via `runtime/differential` (ADR-0029
  comparison path) is scoped out of this contract until Phase 2.5
  so the model-vs-wasmtime diff needs real component inputs.
