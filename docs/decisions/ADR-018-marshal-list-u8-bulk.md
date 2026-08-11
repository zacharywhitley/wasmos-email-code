# ADR-018 — MARSHAL-LIST-U8-BULK: bulk memcpy fast path for `list<u8>` in the guest→guest marshal walker

- Status: **Proposed**
- Date: 2026-08-10
- Depends on: [ADR-008](ADR-008-runtime-guest-wit-canonical-export.md)
  (defines the runtime-guest canonical export surface this marshal
  layer serves), [ADR-015](ADR-015-reentrancy-invariants.md) (Wall-27
  JSPI re-entry discipline this ADR is trivially compatible with —
  the fast path is a pure local memcpy that touches no `with_state`
  singleton).
- Sourced from:
  [`cognition/docs/ort-104s-bench-investigation.md`](../../../cognition/docs/ort-104s-bench-investigation.md)
  §"Ranked mitigation catalog" — **GRAPH-LOAD-BYTES-VIEW-SEAM (P1,
  MEDIUM confidence, 4-6 s save)**.
- Related:
  - `crates/wasmcm-runtime/src/marshal.rs` —
    `load_list` (~L3264), `load_list_dyn` (~L4933), `store_value_at`
    List arm (~L2651), `store_value_at_dyn` List arm (~L5215). All four
    are the guest→guest canonical-ABI walker sites this ADR patches.
  - `crates/wasmcm-runtime-guest/src/codec.rs` — the
    `TAG_LIST_U8_VIEW=25` wire fast path (commit `6111804`) this ADR
    is the interpreter-layer analog of.
  - [ADR-017](ADR-017-trampoline-inline-per-import-seam.md) — the
    per-crossing shim-bypass seam for host callbacks. Complementary
    but distinct: ADR-017 attacks the **host-callback** (guest→JS/JVM)
    crossing at the wit-bindings shim layer; ADR-018 attacks the
    **guest→guest** crossing at the interpreter marshal layer. Both
    are wire-transparent, feature-gated in ADR-017 (Wall-27 caution),
    unconditional here (no Wall-27 surface).

## Summary

The wasi-nn-ORT adopt-mode bench attributes 6836 ms (median, 10.9% of
62 s wall) to the guest→guest cross-component crossing of a 14 MB
`list<u8>` argument on `wasi:nn/graph.load(bytes, encoding, target)`
— smoke consumer → wasi-nn-ort-component satisfier. Wire encoding is
NOT the bottleneck (the sender's `TAG_LIST_U8_VIEW` fast path already
emits `[u32 tag][u32 len][14 MB bytes]` inline). The bottleneck lives
one layer down, in the `wasmcm-runtime` marshal walker
(`marshal.rs`), where the guest→guest canonical-ABI hop materializes
`list<u8>` twice — once as sender canon-lower reads guest memory, once
as receiver canon-lift writes guest memory — and both hops walk each
byte through `load_value_at` / `store_value_at` one at a time:

1. **Sender canon-lower** (`load_list_dyn`): for each of the 14M
   bytes, calls `engine.memory_read_u8(memory, addr)` and constructs
   a `ComponentValue::U8(b)` enum variant. Materialized as
   `ComponentValue::List(Vec<ComponentValue>)` — 14M enum slots at
   ~32-48 bytes each = **~448-672 MB** of transient heap on the
   runtime host.
2. **Receiver canon-lift** (`store_value_at_dyn` List arm): for each
   of the 14M `ComponentValue::U8(b)` slots, calls
   `engine.memory_write(memory, addr, &[b])` — one memory-write
   crossing per byte.

Per-byte cost at ~80-150 ns × 2 directions × 14M bytes accounts for
**~2.2-4.2 s of the 6836 ms directly**. The remainder is
`Vec<ComponentValue>` heap alloc/init/drop (14M destructor calls),
allocator pressure, and cache-hostile scan patterns.

This ADR patches the four marshal walker sites to detect
`elem_ty == PrimValType::U8` and take a bulk-memcpy fast path:

- **Load side**: one `engine.memory_read(memory, ptr, count)` (returns
  `Vec<u8>` of the full payload) → wrap each byte as
  `ComponentValue::U8` in a `Vec<ComponentValue>` of exact capacity.
  Removes 14M single-byte memory_read crossings.
- **Store side**: pattern-match `List(items)` where every item is
  `ComponentValue::U8(_)` → collect bytes into a stack `Vec<u8>` of
  exact capacity → one `engine.memory_write(memory, ptr, &bytes)`.
  Removes 14M single-byte memory_write crossings.

Result semantics are byte-identical — the fast path still produces
`ComponentValue::List(Vec<ComponentValue::U8>)` on the load side and
consumes the same shape on the store side. No wire change, no WIT
change, no `ComponentValue` enum change, no downstream pattern-match
update.

Expected reward: **~2-3 s of the 6836 ms** (30-45% reduction on the
graph.load crossing). The remaining ~3 s is the 14M-element
`Vec<ComponentValue>` heap footprint itself (alloc + init + drop),
which this ADR does not attack — collapsing THAT requires a new
`ComponentValue::Bytes(Vec<u8>)` variant (Option B in
§"Rejected / deferred alternatives"), deferred behind a follow-on ADR
if measurement shows the residual is worth it.

## Context

### Attribution: where does the 6836 ms go?

Source-of-truth walk of `marshal.rs` for a `list<u8>` guest→guest
crossing at 14 MB (14,000,000 bytes):

**Sender canon-lower** — `load_list_dyn` at ~L4933:

```rust
fn load_list_dyn(...) -> Result<ComponentValue, RuntimeError> {
    if count == 0 { return Ok(ComponentValue::List(Vec::new())); }
    let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
    let mut out = Vec::with_capacity(count as usize);        // 14M cap
    for i in 0..count {                                       // 14M iters
        let step = i.checked_mul(elem_size)?;
        let addr = ptr.checked_add(step)?;
        out.push(load_value_at_dyn(                           // → U8 arm
            engine, component, local_types, elem_ty, memory, addr,
            encoding, resources,
        )?);
    }
    Ok(ComponentValue::List(out))
}
```

The U8 arm inside `load_prim_at_dyn` (~L4843):

```rust
U8 => {
    let b = engine
        .memory_read_u8(memory, u64::from(offset))            // 14M crossings
        .map_err(RuntimeError::Engine)?;
    Ok(ComponentValue::U8(b))                                 // 14M enum slots
}
```

Cost breakdown per byte (Node 26 arm64 Apple, wgpu-native host, JSPI):

| Step | Per-byte cost | ×14M |
|---|---:|---:|
| `engine.memory_read_u8` (dyn-dispatch + bounds-check + read) | ~80-150 ns | 1.1-2.1 s |
| `ComponentValue::U8` construction + Vec push | ~10-20 ns | 0.14-0.28 s |
| **Load subtotal (sender canon-lower)** | | **1.3-2.4 s** |

**Receiver canon-lift** — `store_value_at_dyn`, List arm at ~L5215:

```rust
DefValType::List(elem_ty) => {
    let ComponentValue::List(items) = value else { ... };
    let elem_size = size_of_vt_local(component, local_types, elem_ty)?;
    let count = items.len() as u32;
    let total = elem_size.checked_mul(count)?;
    let ptr = call_realloc_dyn(engine, realloc, elem_align, total)?;
    if count > 0 {
        for (i, item) in items.iter().enumerate() {           // 14M iters
            let step = (i as u32).checked_mul(elem_size)?;
            let addr = ptr.checked_add(step)?;
            store_value_at_dyn(                               // → U8 arm
                engine, component, local_types, elem_ty, item, memory, addr,
                realloc, encoding, resources,
            )?;
        }
    }
    // ... write [ptr, count] header at `offset`
}
```

The U8 arm inside `store_prim_at_dyn`:

```rust
U8 => {
    let ComponentValue::U8(b) = value else { ... };
    engine.memory_write(memory, u64::from(offset), &[*b])?;   // 14M crossings
    Ok(())
}
```

Cost breakdown per byte:

| Step | Per-byte cost | ×14M |
|---|---:|---:|
| Pattern-match + `engine.memory_write(_, _, &[b])` | ~80-150 ns | 1.1-2.1 s |
| **Store subtotal (receiver canon-lift)** | | **1.1-2.1 s** |

**Heap allocation cost** — `Vec<ComponentValue>` of 14M elements:

`ComponentValue`'s largest variant is `Variant { case: String,
case_index: u32, payload: Option<Box<ComponentValue>> }` — String is
24 bytes + u32 4 bytes + `Option<Box<_>>` 8 bytes + enum discriminant
+ padding ≈ **32-48 bytes per slot**. 14M × 32 bytes = **448 MB**
transient heap. 14M × 48 bytes = **672 MB** in the worst case.

| Step | Cost |
|---|---:|
| `Vec::with_capacity(14M)` — one 448-672 MB `alloc` | ~50-200 ms |
| Zero-init + per-slot construction (dominated by the load loop above) | included above |
| Drop: 14M `ComponentValue` destructors after the crossing returns | ~200-500 ms |
| **Heap subtotal** | **~250-700 ms** |

**Attribution total: ~2.7-5.2 s**, sitting inside the 6836 ms
measurement window. Remainder (~1.6-4.1 s) is allocator overhead at
that scale, cache-line churn, and the underlying V8 wasm engine's
memory_read/write costs (the ~80-150 ns per call band captures the
lower-to-middle of this range; V8's engine-boundary cost may sit
higher under JSPI).

Confidence: **MEDIUM-HIGH on attribution direction** (mechanism is
verified by source reading), **MEDIUM on absolute numbers**
(per-call costs are estimates in the 80-150 ns band; measurement
would tighten them but the direction — bulk memcpy dominates — is
robust across the whole band).

### Why the codec's TAG_LIST_U8_VIEW does not help here

The `codec.rs` fast path (commit `6111804`) attacks the *wire
codec* used by `wasmcm_call_export_v2` and `wasmcm_host_call` —
serialising a `Vec<ComponentValue>` into a byte frame for JS to
memcpy through JSPI, then decoding on the other side. It replaced
5N wire bytes (per-element boxed `TAG_U8`) with N+8 wire bytes
(inline `TAG_LIST_U8_VIEW`).

That wire codec **is not on the guest→guest crossing path.** The
guest→guest path runs entirely inside `wasmcm-runtime`'s marshal
walker — sender canon-lower reads sender's linear memory,
materializes ComponentValues, receiver canon-lift writes those
ComponentValues into receiver's linear memory. No wire codec, no
frame, no JSPI. The 14 MB bytes never leave the runtime host's
address space; they're just walked one-byte-at-a-time on both
sides of the interpreter.

The `TAG_LIST_U8_VIEW` name is deliberately preserved as the codec's
existing arm (it still applies to host-callback and export-call
frames); this ADR's fast path is the *marshal-layer* analog for the
interpreter's canon-lower/lift walkers. Both share the design
principle "detect u8 element type at the boundary, bulk memcpy
instead of walking byte-by-byte" but they land at different layers
and require independent code.

### Why NOT a bulk-bytes extern (PC-1 analog)?

The initial framing in the ORT investigation
(`GRAPH-LOAD-BYTES-VIEW-SEAM`, §"Ranked mitigation catalog") reads
naturally as a "bulk-bytes extern" seam analogous to ADR-017's
`wasmcm_host_call_v2` raw extern — bypass the wit-bindings shim, pass
a `(ptr, len)` pair by reference through a raw C ABI, let the
receiver read the source's memory directly.

That framing works for **guest→JS host** crossings (host callback):
the sender is a wasm guest, the receiver is JS which sits in a
separate address space accessed via a JSPI-suspending import. Bypassing
the wit-bindings shim was the win — it drops the per-crossing shim
overhead.

For **guest→guest** crossings the situation is different:

- The bytes physically live in the sender's linear memory (14 MB in
  smoke's memory). The wasm-cm runtime holds handles to BOTH linear
  memories (sender and receiver) — they're both `MemoryHandle`s the
  same `HostEngine` manages. No JSPI hop, no cross-runtime handle
  translation.
- The Canonical ABI requires the receiver to **own** its copy of the
  bytes at the interface boundary (list<u8> semantics — the receiver
  can freely mutate its bytes). So a shared-memory alias would violate
  the ABI contract; a copy is required.
- The right shape is therefore a **single bulk memcpy** at the
  marshal layer, not a raw extern. There is no shim to bypass —
  `marshal.rs` IS the shim.

A raw extern approach for guest→guest would have to invent a wire
tunnel through the wasm-cm-runtime that ferries a `(sender_memory,
ptr, len, receiver_memory, dest_ptr)` tuple past the ComponentValue
materialization. That is what the marshal fast path does directly,
without a new wire.

## Design

### The seam: `elem_ty == PrimValType::U8` bulk fast path in `marshal.rs`

Four sites patched. Each site's fast-path is a ~10-line branch above
the existing byte-at-a-time loop.

#### 1. `load_list` (`&mut impl HostEngine`, ~L3264)

Sender canon-lower, owned-engine path (used by the M7-style
`Instance` variant of `ImportedInstance`).

```rust
fn load_list(
    component: &Component,
    elem_ty: &ValType,
    engine: &mut impl HostEngine,
    memory: MemoryHandle,
    ptr: u32,
    count: u32,
    encoding: StringEncoding,
    resources: &mut ResourceCtx<'_>,
) -> Result<ComponentValue, RuntimeError> {
    if count == 0 {
        return Ok(ComponentValue::List(Vec::new()));
    }
    // Fast path: list<u8> — one bulk memory_read + wrap each byte.
    // Removes N single-byte memory_read crossings for large payloads
    // (14 MB models on wasi:nn/graph.load(list<u8>)); on small lists
    // the extra bulk read is a wash vs the loop. Wire-transparent —
    // still produces ComponentValue::List(Vec<U8>).
    if matches!(elem_ty, ValType::Prim(PrimValType::U8)) {
        let bytes = engine
            .memory_read(memory, u64::from(ptr), u64::from(count))
            .map_err(RuntimeError::Engine)?;
        let mut out = Vec::with_capacity(bytes.len());
        for b in bytes {
            out.push(ComponentValue::U8(b));
        }
        return Ok(ComponentValue::List(out));
    }
    // Existing byte-at-a-time loop (unchanged) for non-u8 element types.
    let elem_size = size_of_vt(component, elem_ty)?;
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        // ...
    }
    Ok(ComponentValue::List(out))
}
```

#### 2. `load_list_dyn` (`&dyn HostEngine`, ~L4933)

Sender canon-lower, callback-engine path (used by the canon-lower
trampoline whose surface takes `&dyn HostEngine`). Byte-for-byte
identical pattern as `load_list`.

#### 3. `store_value_at`, List arm (~L2651)

Receiver canon-lift, owned-engine path. Pattern-match every item as
`ComponentValue::U8(_)`; if all match, collect into a `Vec<u8>` of
exact capacity and issue one bulk `memory_write`.

```rust
DefValType::List(elem_ty) => {
    let ComponentValue::List(items) = value else {
        return Err(type_mismatch("list", value));
    };
    let elem_size = size_of_vt(component, elem_ty)?;
    let elem_align = align_of_vt(component, elem_ty)?;
    let count = items.len() as u32;
    let ptr = if count == 0 {
        0
    } else {
        let total = elem_size.checked_mul(count)?;
        let ptr = call_realloc(engine, realloc, elem_align, total)?;
        // Fast path: list<u8> — collect bytes + one bulk memory_write.
        // The elem_ty match is redundant with the item shape check
        // (items are always U8 iff elem_ty is U8, by wit-bindgen
        // typing) but we check elem_ty because it is the authoritative
        // schema declaration; the item shape is a runtime witness.
        if matches!(elem_ty, ValType::Prim(PrimValType::U8)) {
            let mut bytes = Vec::with_capacity(items.len());
            for item in items {
                let ComponentValue::U8(b) = item else {
                    return Err(type_mismatch("u8", item));
                };
                bytes.push(*b);
            }
            engine.memory_write(memory, u64::from(ptr), &bytes)?;
        } else {
            for (i, item) in items.iter().enumerate() {
                // ... existing byte-at-a-time store_value_at loop
            }
        }
        ptr
    };
    let mut header = [0u8; 8];
    header[..4].copy_from_slice(&ptr.to_le_bytes());
    header[4..].copy_from_slice(&count.to_le_bytes());
    engine.memory_write(memory, u64::from(offset), &header)?;
    Ok(())
}
```

#### 4. `store_value_at_dyn`, List arm (~L5215)

Receiver canon-lift, callback-engine path. Same pattern as
`store_value_at`.

### Wire compatibility

Zero wire change. The ComponentValue produced on the load side is
`ComponentValue::List(Vec<ComponentValue::U8>)` — bit-identical to
the byte-at-a-time result. The store side consumes the same shape.
Every downstream consumer that pattern-matches on `List(items)` and
walks `items` for `U8(_)` continues to work unchanged. The
[TAG_LIST_U8_VIEW codec fast path](../../crates/wasmcm-runtime-guest/src/codec.rs)
that follows in a separate codec pass still sees the same
`List(Vec<U8>)` on entry and takes its own fast path.

### Backward compatibility

Unconditional landing (no feature flag), matching the precedent of
commit `6111804` which introduced TAG_LIST_U8_VIEW similarly
unconditionally. Reasoning:

- The fast path is bit-identical in output to the slow path — no
  semantic change on any path.
- Small-list regression is nil: one bulk `memory_read(_, ptr, count)`
  for `count < 8` costs ~50-80 ns, vs `count × (50-150 ns)` for the
  loop. Fast path is always ≤ slow path for u8 lists.
- No error-shape change: `memory_read` returns `Err(Engine)` on
  out-of-bounds, same shape as the loop's `memory_read_u8` errors.
- No Wall-27 surface: fast path touches no `with_state` singleton,
  no `RefCell`, no re-entrant path. Pure local memcpy through the
  `HostEngine` trait — the same trait the byte-at-a-time loop uses.

Contrast ADR-017's feature-flag conservatism: ADR-017 added a new
`env.wasmcm_host_call_v2` raw extern which requires the *embedder* to
opt in by binding the extern in its loader. If the embedder does not
bind it, instantiation fails at link. That's why the feature flag
gates the guest-side declaration until adopters catch up. This ADR
adds no new extern, no new import, no new surface — nothing for an
embedder to catch up to. Landing unconditionally is safe.

### Wall-27 JSPI re-entry safety

The four patched sites do not touch `wasmcm-runtime-guest`'s
`with_state` singleton, do not borrow `GLOBAL.inner`, and do not
invoke any function that does. They operate exclusively on:

- `component: &Component` — a `&`-shared reference held for the
  call duration.
- `engine: &mut impl HostEngine` / `&dyn HostEngine` — the runtime's
  own engine handle, borrowed for the call.
- `memory: MemoryHandle` — an opaque handle the engine holds; no
  runtime state.
- `resources: &mut ResourceCtx<'_>` — per-call scratch, no singleton
  binding.

The fast path adds one `engine.memory_read` on the load side and one
`engine.memory_write` on the store side, both of which are already
used by adjacent walker code (e.g. `load_string` at L3318 and the
list header write at L2684). Neither can transitively re-enter
`with_state` because `HostEngine`'s memory_read/write implementations
are pure address-space operations on the wasm linear memory.

> **Invariant (MARSHAL-LIST-U8-BULK fast path).** The four fast paths
> — `load_list` / `load_list_dyn` / `store_value_at` List arm /
> `store_value_at_dyn` List arm — must not directly or transitively
> touch any `wasmcm-runtime-guest` singleton (`with_state`,
> `precompiled_registry`, `host_func_registry`, `runtime_state`),
> must not borrow `GLOBAL.inner`, and must not invoke any function
> that does. Only `engine.memory_read` / `engine.memory_write` /
> `call_realloc[_dyn]` and the `Vec<u8>` / `Vec<ComponentValue>`
> byte-copy loops between them are permitted.

Because `wasmcm-runtime` (the crate this ADR patches) does not depend
on `wasmcm-runtime-guest`, the invariant is preserved by construction
— there is no `use crate::runtime_state::with_state` reachable from
`marshal.rs`. Confirming grep at code-review time is a mechanical
one-liner: `grep -rn "with_state\|GLOBAL" crates/wasmcm-runtime/src/marshal.rs`
must return empty.

### Rejected / deferred alternatives

**Option A — this ADR.** Bulk memcpy fast path at the four marshal
walker sites. Wire-transparent, Wall-27-agnostic, ~50 LoC change.
Expected save: ~2-3 s of the 6836 ms.

**Option B — new `ComponentValue::Bytes(Vec<u8>)` variant.**
Introduces a distinct variant in `wasmcm-canonical`'s
`ComponentValue` enum carrying raw bytes. The `load_list_dyn` fast
path returns `ComponentValue::Bytes(bytes)` directly (no per-byte
enum slot); every downstream `List(items)` pattern-match adds a
sibling `Bytes(bytes)` arm. Removes the 14M `ComponentValue` heap
slots (the ~448-672 MB transient heap), on top of the memory_read
crossing collapse. Expected additional save: ~2-3 s of the 6836 ms
beyond Option A.

**Deferred** — Option B is a much wider refactor. Every
`match ComponentValue::List(_)` in `wasmcm-runtime`,
`wasmcm-runtime-guest`, `wasmcm-canonical`, `wasmcm_tools_core`,
component-json emit, WIT test fixtures, etc. would need to be
updated to handle the new arm. `#[non_exhaustive]` on the enum means
the addition is source-compat but semantically every consumer that
currently reads `list<u8>` via `List(items)` misses the fast path
until updated. Landing Option A first, measuring the residual, and
scoping Option B against the measured residual is the incremental
approach.

**Option C — raw-extern bulk-bytes seam (PC-1 analog).**
Analogous to ADR-017's `wasmcm_host_call_v2`: a new
`wasmcm_bulk_bytes_view` raw extern the sender guest calls with
`(dest_memory_id, dest_ptr, src_ptr, src_len)`, bypassing the
marshal walker entirely. **Rejected** — the marshal walker is not the
shim being bypassed; it is the RIGHT layer to attack. A bulk-bytes
extern would replicate the same memcpy logic Option A puts inside
the walker and additionally require a WIT-schema-aware host to route
`list<u8>` args to the special extern. Option A subsumes it with
less machinery.

**Option D — linear-memory aliasing.** Have the runtime map the
sender's memory region into the receiver's memory or vice versa,
skipping the copy altogether. **Rejected** — the Canonical ABI
requires the receiver to own its bytes at the boundary. An aliased
region would violate the receiver's ownership contract (the receiver
can mutate `list<u8>` bytes freely, which would race the sender). The
memcpy is semantically required; the fix is to do ONE memcpy per
list, not 14M.

## Rollout

1. **Land wasm-cm-side.** Patch the four marshal sites (`load_list`,
   `load_list_dyn`, `store_value_at`, `store_value_at_dyn`). Add
   unit tests in `marshal.rs` for the four sites, asserting
   byte-identical results between fast and slow paths for
   representative payloads (0 / 1 / 1023 / 1024 / 1 MB / 14 MB).
   Rebuild `wasmcm-runtime` and `wasmcm-runtime-guest` (the
   downstream that vendors the runtime into its guest wasm blob).
2. **Cognition local: rebuild + vendor.** Rebuild
   `wasmcm_runtime_guest.wasm` from the new source, re-vendor via
   `web/scripts/vendored-binaries.json` at
   `web/public/adopt/wasmcm_runtime_guest.wasm`. Rebuild the
   composed wasi-nn-ORT variant (`bash scripts/compose-adopt.sh
   --provider=wasi-nn-ort-webgpu` +
   `bash scripts/compose-wasi-nn-ort-smoke.sh`).
3. **Measure.** Run `node
   web/test/bench-adopt-wasi-nn-ort-webgpu.mjs` 3-5 times. Delta on
   the `graph::load 14 MB list<u8> cross-component crossing` phase
   in `cognition/docs/ort-104s-bench-investigation.md`'s attribution
   table. Correctness gate: `argmax=470,
   argmax_value=15205.5009765625` must hold.
4. **Report to `cognition/docs/perf-mitigation-plan.md`.** Add the
   measured save + confidence-tier confirmation. If measured save
   is materially below the ~2-3 s estimate, investigate before
   scoping Option B.
5. **Follow-up ADR (deferred).** If the measured residual after
   Option A is > 2 s AND that residual attributes to
   `Vec<ComponentValue>` heap pressure (not the underlying
   `memory_read`/`memory_write` costs), scope Option B
   (`ComponentValue::Bytes(Vec<u8>)` variant) as ADR-019.

## Consequences

**Positive:**

- Guest→guest `list<u8>` crossings collapse from 2N per-byte
  memory_read/write calls to 2 bulk memory_read/write calls (one on
  each side of the interpreter). N=14M becomes 2 crossings.
- ~2-3 s wall time recovered per ORT MobileNetV2 inference on the
  `graph::load` phase (30-45% of the 6836 ms attribution). Applies
  equally to any guest→guest `list<u8>` crossing at any size — TVM,
  future wasi:nn providers, wasi-fs pass-through, opencv-wasm image
  loads.
- Wire-transparent — no wit-bindgen consumer update, no wasm binary
  re-vendor beyond the runtime-guest itself.
- Sets up Option B's landing path: measurement after Option A
  cleanly attributes the residual to the ComponentValue heap
  footprint, telling us whether the follow-on refactor is worth it.

**Negative:**

- Adds four fast-path branches to hot marshal walker sites. Each
  branch adds ~10 LoC; total ~40 LoC. Wire-transparent so unit test
  coverage is easy (fast/slow byte-identity).
- The store-side fast path pattern-matches `ComponentValue::U8` on
  every item and returns `type_mismatch("u8", item)` on the first
  non-U8. Same behaviour as the loop path would produce inside the
  U8 arm's `store_prim_at_dyn`, so error semantics are preserved,
  but the failure surface shifts from "per-element type mismatch at
  index i" to "list contents fail the U8 witness". Downstream error
  consumers that key on the exact `TypeMismatch` payload are
  unaffected — both paths surface the same
  `CanonError::TypeMismatch` variant.
- The Option A ceiling is ~2-3 s of the 6836 ms; the residual (~3
  s) needs Option B to attack. This ADR alone does not close the
  gap to the "10-30 ms" ceiling measured on the JS↔guest boundary
  after TAG_LIST_U8_VIEW landed.

**Neutral:**

- `ComponentValue`'s `#[non_exhaustive]` enum is unchanged — no
  match-arm churn in downstream consumers.
- The `TAG_LIST_U8_VIEW=25` codec fast path is orthogonal and
  continues to apply to `wasmcm_call_export_v2` /
  `wasmcm_host_call` wire frames (which are not on the guest→guest
  crossing path this ADR patches).
- Feature-flag conservatism is not needed here — the change is
  wire-transparent and semantically identical to the slow path.

## Scope explicitly NOT in this ADR

- The `ComponentValue::Bytes(Vec<u8>)` variant (Option B). Follow-on
  ADR if measurement justifies.
- Fast paths for other primitive types (`list<u16>`, `list<u32>`, ...).
  The ORT bench does not have those on the hot path; leave until
  measurement calls for it.
- Any change to `wasmcm-runtime-guest`'s `host_callback_dispatch`
  path — that is ADR-017's territory (host callbacks, not
  guest→guest).
- Any change to the `TAG_LIST_U8_VIEW` codec (commit `6111804`) —
  that is the wire-frame codec, orthogonal to the marshal walker.
- Any change to `wasi:nn/graph.load`'s WIT signature — the argument
  stays `list<u8>`; this ADR is a runtime-side optimization only.
- Cognition-side workarounds (path-passing satisfier, preopen-based
  fd handoff). Those are cognition's call to make against its
  own component surface and would land as separate cognition PRs.

## Deferred (explicitly not decided here)

- Whether to also fast-path `list<s8>` (byte-identical wire, distinct
  ValType). The bench does not exercise it; landing it costs one
  extra `matches!` arm.
- Whether the store-side fast path should skip the `ComponentValue::U8`
  witness loop and trust wit-bindgen's schema — measured cost of the
  witness loop is ~30-50 ns × 14M = 420-700 ms, non-trivial. Deferred
  because trusting the schema means a downstream bug that produces a
  mixed-type List gets discovered by wire-truncation instead of a
  clean type-mismatch error.
- Cache-invalidation policy for the byte-identity unit tests — how
  often we assert bit-parity between fast and slow paths across
  representative payload sizes.

## Verification checklist

Before this ADR moves from Proposed to Accepted:

- [ ] wasm-cm PR lands the four fast paths + unit tests
      (`cargo test -p wasmcm-runtime marshal::tests::list_u8_bulk`)
      asserting byte-identity between fast and slow paths for
      payloads of size 0 / 1 / 1023 / 1024 / 1 MB / 14 MB.
- [ ] `grep -rn "with_state\|GLOBAL" crates/wasmcm-runtime/src/marshal.rs`
      returns empty (Wall-27 invariant check).
- [ ] cognition rebuild + wasi-nn-ORT adopt bench shows a wall save
      of ~2-3 s on `graph::load 14 MB list<u8> cross` phase (±30%
      tolerance).
- [ ] cognition wasi-nn-ORT adopt bench correctness gate
      (`argmax=470, argmax_value=15205.5009765625`) holds across 3
      instrumented runs.
- [ ] `cognition/docs/ort-104s-bench-investigation.md` §"Ranked
      mitigation catalog" gets an "Landed" note under
      GRAPH-LOAD-BYTES-VIEW-SEAM pointing to this ADR.
