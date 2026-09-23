# Wasmos runtime-abstraction — security posture

**Date opened**: 2026-09-16
**Status**: canonical doctrine. Every primitive proposal
below Phase 6.20 (inclusive) evaluated against this doc.

Wasmos is a sandbox first, an abstraction second. The
runtime abstraction MUST preserve wasmtime's security model
— the model that makes wasm suitable for untrusted code in
the first place. If a proposed primitive shifts capability
enforcement from the type system to policy or documentation,
the primitive is rejected.

## The three load-bearing invariants (wasmtime baseline)

1. **Store-ownership is the capability.** Every mutation of
   guest state requires `&mut Store`. If you don't have it,
   you can't touch state — the borrow checker enforces this
   at the type level. There is no "trusted context" concept;
   there are only `&Store` and `&mut Store` borrows.

2. **Cross-instance sharing is opt-in via imports.** The
   linker at instantiate time is the only moment host-
   supplied values become visible to a guest. After
   instantiate, the guest sees exactly what the linker
   wired and nothing else. There is no way to "reach into"
   another instance after the fact.

3. **The host-guest boundary is enforced by the type
   system, not by policy.** `Memory::data(&store) -> &[u8]`
   requires the store borrow because that's what makes the
   pointer valid; the compiler enforces the lifetime.
   Documentation-level "don't do X" rules are unacceptable
   substitutes.

## The primitive-safety rubric

A primitive proposal MUST answer these before landing:

1. **Where is the `&mut Store` capability?** In wasmtime,
   who holds the mutable store borrow at each step of the
   proposed operation? In wasmos, what enforces the
   equivalent?

2. **Does the primitive return an opaque handle that
   outlives a specific store borrow?** If so, capability
   enforcement has moved from the type system to opaque
   wrappers. That's a red flag.

3. **Does the primitive let a caller operate on state they
   would not have `&mut Store` access to in wasmtime?** If
   yes, retract.

4. **What is the concrete workload the primitive derives
   from?** Per ADR-0029 §7 — abstract primitives that don't
   derive from a real workload are speculative and don't
   ship.

5. **Can the workload be modeled as a COMPOUND primitive
   that the adapter runs internally, rather than as a set
   of raw primitives the caller composes?** Compound
   operations keep capability enforcement inside the
   adapter boundary; raw primitives push it to the consumer.
   Compound is preferred.

## Evaluation of primitives landed / proposed 2026-09-16

| Phase | Primitive | Verdict | Notes |
|-------|-----------|---------|-------|
| 6.13 | `MemoryView<'a>` (bytes/bytes_mut/size_pages) | **KEEP** | Borrow-scoped, cannot escape instance. Matches `wasmtime::Memory::data(&store)` shape. |
| 6.14 | `consumer_state_mut` | **KEEP** | Fiji-owned host state, not sandbox surface. |
| 6.16 | `GlobalDescriptor` + `Runtime::create_global` returning opaque `Global` handle | **RETRACT create_global** (keep GlobalDescriptor) | Opaque `Global` handle outlives store borrows → capability leaks into opaque wrapper. Descriptor stays because Shape A imports use it (adapter creates inside its own store, wires as import, no handle out). |
| 6.17 | `TableDescriptor` + `Runtime::create_table` returning opaque `Table` handle | **RETRACT create_table** (keep TableDescriptor) | Same as 6.16. |
| 6.18 Shape A | `ExecutionContext.core_global_imports` + `.core_table_imports` maps | **KEEP** | The reference pattern. Consumer provides descriptor (data), adapter creates handle inside its own store, wires as import. Handle never leaves the adapter. This is exactly what wasmtime's `Linker::define(&mut store, ..., Global::new(...))` does — capability enforcement stays in the adapter. |
| 6.18 PreparedInstance | `Runtime::prepare(module) -> PreparedInstance` builder | **RETRACT** | Would leak store lifetime through opaque handle. Shape A covers the actual workload; the builder was speculative. |
| 6.19 | `install_funcref_into_table(dest, table, slot, source, export)` | **RETRACT** | Takes two opaque instances and cross-wires them. Caller doesn't need to prove they own the shared store — opaque wrappers hide ownership. Punches a hole between instances the caller may not have privilege over both. |
| 6.20 | `multi_instantiate(plan) -> Vec<ModuleInstance>` | **RETRACT** | Returns `Vec` of instances that operate independently despite shared store. Loses the ownership check wasmtime enforces via `&mut Store`. |
| 6.21 (proposed) | Post-instantiate `Global::set` on shared store | **NEVER LAND** | Would let caller mutate a global via `&mut ModuleInstance` — but if imported from shared store, mutation affects other instances. Shared-mutable-state hazard invisible at the wasmos type level. |
| 6.22 (proposed) | Returned-globals from Shape A | **NEVER LAND** | Same shared-mutable-state hazard PLUS opaque handle outlives any specific borrow. |

## The compound-primitive discipline

The retracted primitives (6.19, 6.20, 6.21, 6.22) all targeted
one concrete workload: fiji-jit-broker's dylink loader
(peer + guest sharing memory + table, with post-instantiate
funcref resolution).

The correct shape for that workload is ONE compound
primitive that the adapter runs internally end-to-end:

```rust
Runtime::instantiate_dylink_pair(
    peer: &CompiledModule,
    peer_context: ExecutionContext,
    guest: &CompiledModule,
    guest_context: ExecutionContext,
) -> RuntimeResult<(ModuleInstance, ModuleInstance)>
```

The adapter does the ENTIRE dylink dance internally:
  * Parse dylink.0 metadata from both module bytes.
  * Allocate the shared store, shared memory, shared table.
  * Wire cross-imports (guest imports libc exports).
  * Instantiate both modules.
  * Run `resolve_gots` to populate table slots with resolved
    funcrefs.

Consumers see two opaque instances that ARE dylink-linked
but CANNOT punch holes between them post-instantiate. The
funcref-forward + shared-store operations happen inside the
adapter's `&mut Store` borrow — capability enforcement never
leaks.

**"Isn't this JVM-adjacent?"** No — dylink is a wasm / wasi-
sdk concept, not a JVM concept. Any wasi-sdk PIC consumer
would use this primitive, not just fiji-jit-broker. It
satisfies ADR §7 (per-workload primitive derivation) without
JVM-specific verbs.

## Rules for future primitive proposals

1. **Load the rubric above** as the first step of any
   design doc.

2. **Prefer compound primitives to raw primitives** when
   the concrete workload composes multiple raw operations.
   Compound = adapter enforces capabilities inside its own
   `&mut Store` borrow.

3. **Never return an opaque handle to guest-owned state
   that outlives a specific borrow.** Descriptors (data)
   in, opaque instance handles out is fine; opaque
   Global/Table/Memory handles out is not.

4. **Never expose cross-instance state manipulation** as a
   raw primitive. If two instances need to share state, that
   sharing lives inside a compound primitive (like the
   dylink pair) or via import wiring at instantiate time.

5. **Ask "what would this let a malicious caller do?"** If
   the primitive is API surface, treat every caller as
   adversarial. If the answer is "compromise the sandbox
   between instances", retract.

## Related

  * ADR-0029 §7 (per-workload primitive derivation)
  * ADR-0029 §9 (host-import registration surface)
  * ADR-0029 §12 (capability model)
  * Phase 6.13 MemoryView — the "keep" example.
  * Phase 6.18 Shape A imports — the reference wire-up pattern.

## Follow-up review pass — 2026-09-16 (later)

A second security-focused review of the surviving primitives
found four issues; all four addressed:

### Finding #1 (HIGH) — `Runtime::deserialize_module` trust boundary

`Runtime::deserialize_module(&self, Vec<u8>)` accepted raw
bytes with a prose-only trust boundary. Wasmtime's own
`Module::deserialize` is documented as unsafe; the wasmos
wrapper hid that behind an ordinary API. **Fix**
(`87849d71` + `46522ff78`): introduced `SerializedModule`
opaque newtype. Only safe constructor is
`CompiledModule::serialize`; restoring persisted bytes
requires `unsafe SerializedModule::from_bytes_unchecked`.
The runtime-api crate opts into `#![allow(unsafe_code)]`
with a header comment naming this one unsafe fn — the
workspace-level `deny(unsafe_code)` posture is preserved
elsewhere.

### Finding #2 (MEDIUM) — JIT-install-into-table docs + capability location

`compile_module_and_install_into_table` (callback-scope, in
`CoreImportContext`) is dynamic wasm-code loading. Capability
was constructed inline via `CapabilityId::from(...)` and docs
didn't flag it as code-injection. **Fix** (`eac16b3c`): moved
capability to `well_known::WASMOS_JIT_INSTALL_INTO_TABLE`;
the method's docs carry a "Security posture" section
explaining the trust model and what adapter implementers must
enforce for callback-scope invocations.

**2026-09-17 follow-up:** the sibling host-side variant on
`ModuleInstance` was removed. No consumer wired it, and the
callback-scope variant covers the guest-initiated JIT-install
pattern. The capability slug survives (still gates the
callback-scope variant); the trait method + `CallerExportImport`
type are gone from the API surface.

### Finding #3 (MEDIUM) — ExportHandle cross-instance defense-in-depth

`ExportHandle` is `Arc`-backed and can outlive any
specific instance borrow. The type system does NOT
enforce same-instance origin. Lifetime-binding would break
downstream consumers (girder stores handles in long-lived
actor structs). **Fix** (`369f7652`): added runtime
same-instance check to v48 adapter — `WasmtimeInstance`
carries an `instance_id: u64` (monotonic counter); handles
stamp it at `get_export`; `call_export_handle` rejects
mismatched ids with a clean `RuntimeError::msg`. Wasmtime
itself already rejects cross-Store `Func` use, so sandbox
escape was impossible; the wasmos check surfaces cleaner
diagnostics. New smoke `export_handle_same_instance_smoke.rs`
verifies both same-instance success and cross-instance
rejection. ExportHandle doc + `call_export_handle` doc
include adapter-contract requirements for future
implementers.

### Finding #4 (LOW) — SharedMemory doc + capability audit

`SharedMemory::write` takes `&self` not `&mut self`. That
violates the rubric on its face, but it matches
wasmtime's own SharedMemory (which IS the wasm-threads
shared-memory primitive by design). Also found two
inline-constructed capabilities. **Fix** (`52483a88`):
added "Security posture" section to `SharedMemory::write`
explaining the exception (shared bytes ARE the sync
primitive); moved `wasmos:module-instance-memory` and
`wasmos:module-instance-call-indirect` to `well_known`
with full docstrings.

### Review complete

Every wasmos-owned capability now lives in `well_known`
with a doc-comment naming its motivating workload. The one
`unsafe fn` on the api-crate surface
(`SerializedModule::from_bytes_unchecked`) explicitly
mirrors wasmtime's own trust boundary. Every primitive
that mutates via a shared reference has a justification
doc-note pointing at this doctrine. All four smoke test
suites still pass:

  * module_serialize_roundtrip (2 tests, updated for
    SerializedModule)
  * memory_view (2 tests, unchanged)
  * consumer_state_module_instance (2 tests, unchanged)
  * global_table_imports (2 tests, unchanged)
  * export_handle_same_instance (2 tests, NEW)

**No wasmos-side changes needed for the fiji-jit-broker
migration path.** The Fiji-side dylink migration will land
against this stable, security-audited API.
