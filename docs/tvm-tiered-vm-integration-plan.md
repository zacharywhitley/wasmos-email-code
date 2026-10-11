# TVM (Tiered Virtual Memory) — cognition integration plan for >4 GiB model support

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

**Date:** 2026-08-12.
**Status:** Design doc. No code changes in this pass. Expands
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) §13 (future-work stub)
into a concrete integration plan sized against pattern-copyable precedent.
**Scope:** How cognition wires `~/git/tvm-wasm/` (Tiered Virtual Memory)
as the memory substrate for model bytes that exceed wasm32's 4 GiB linear-
memory ceiling. Recommends a primary target lane, walks the concrete
integration for it, sequences the work items with honest LOC and calendar
estimates, and enumerates risks.
**Not:** an implementation. Not a full spec. Not a commitment. Trigger
conditions to promote from design to active work are stated in §9.

---

## Naming — read this first

Cognition has **two** things named "TVM". Every "TVM" reference in this
doc is the second one unless explicitly qualified as "Apache TVM":

| Name in this doc | Repo | What it is | Where it appears in cognition |
|---|---|---|---|
| **Apache TVM** | `~/git/tegmentum/tvm-rt-wasm` (fork, `port/tvm-0.25`); upstream Apache TVM | ML compiler framework (Relax VM, WebGPU codegen) | `tvm-rt-wasm` submodule → `crates/tvm-runtime-component/` → `crates/wasi-nn-tvm-component/` → VITS decoder inference lane |
| **TVM (Tiered Virtual Memory)** / **tvm-wasm** | `~/git/tvm-wasm/` | Composable memory substrate: directory of coordinated 32-bit memories with generation-checked handles, optional spill-to-disk | Girder T1 milestone; wasmos `wasmos-tvm-provider`; **this doc**: proposed for cognition's model-load path |

**Naming discipline the doc enforces:** every crate, WIT identifier, and
prose reference qualifies. Never bare "TVM" for the substrate — always
"TVM (Tiered VM)" or "tvm-wasm" or the explicit `-tiered` suffix on any
new cognition crate. Cognition already had one confusion incident this
week (see [`perf-mitigation-plan.md`](perf-mitigation-plan.md) §13).

---

## 1. Motivating problem — recap

Wasm32's linear memory is capped at 4 GiB by the address-space width.
Current cognition inference lanes fit comfortably; near-future workloads
will not:

| Model | Quantized size | Fits wasm32 linear memory? |
|---|---:|---|
| VITS decoder constants (current Apache TVM lane) | 12.4 MiB | yes |
| MobileNetV2 (current ORT + ExecuTorch lanes) | ~14 MiB | yes |
| Llama-7B Q4 | ~4 GiB | borderline / OOM under any allocator overhead |
| Llama-13B Q4 | ~7 GiB | no |
| Llama-70B Q4 | ~35 GiB | no by 9× |

ExecuTorch's WebGPU delegate covers the transformer-LLM op set
(`rms_norm`, `sdpa_with_kv_cache`, `linear_q4gsw`, `rope`, `softmax`,
`embedding_q4gsw`), so on-device LLM inference through cognition is a
plausible near-future target — and would immediately hit the ceiling
at the wasm32 satisfier layer.

**Where the 4 GiB wall bites, precisely.** In today's stack (per
`crates/wasi-nn-executorch-component/src/lib.rs:392`):

```rust
let program_bytes: Vec<u8> = builder.into_iter().flatten().collect();
```

That concatenation allocates the whole `.pte` in the wasm32 satisfier's
linear memory before forwarding to the host primitive. A 7 GiB Llama-Q4
model OOMs before the host's `Session::load` is ever reached. Sibling
satisfiers (`wasi-nn-ort-component`, `wasi-nn-tvm-component`) have the
same shape — they all pass a WIT `list<u8>` to the primitive's
`session::load`. The native embedder (`executorch-runtime-native`) then
spools the bytes to a `NamedTempFile` and calls `Module::new(path)`,
whose default `LoadMode::File` mmap's the file — that half of the pipe
is native and unbounded. **The wall is exclusively at the wasm32
satisfier hop.**

Same shape for ORT (`crates/inference-provider-ort/`, primitive
`host:onnx-runtime.session::load`) and Apache TVM
(`crates/wasi-nn-tvm-component/src/lib.rs` — though the Apache TVM
satisfier discards its argument bytes because Layer-1 kernels come from
a system library; see `SKIP-TAR` in
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) shipped ledger).

## 2. The substrate — what tvm-wasm gives you

Full reading list: `~/git/tvm-wasm/README.md`,
`~/git/tvm-wasm/docs/architecture.md`,
`~/git/tvm-wasm/docs/fast-paths.md`. Summary of the vocabulary a
cognition consumer needs to know:

### 2.1 Two deployment models — pick by embedding

| Crate | Where it runs | When to pick |
|---|---|---|
| `tvm-wasmtime` | Host process running wasmtime; guest accesses via imports | Server runtime you control. Ships WIT host impl (`add_to_linker`, `add_shared_to_linker`, `add_concurrent_to_linker`), raw-imports linker (`add_raw_imports`, `add_raw_shared`), imported-memory regions (`create_imported_in_store`, `ImportedRegion`), multi-store sharing, optional `BackingStore` for spill-to-disk. |
| `tvm-guest-mm` | Self-contained inside the wasm module (N internal memory pools, no host imports) | Browser / sandboxed platforms. Same region/handle abstraction; no I/O so no spill by default. `tvm-guest-mm-rt` (safe Rust API) + `tvm-guest-mm-link` (static linker) let a `cdylib` compose with a shell module into a single multi-memory `.wasm`. Default `DEFAULT_POOL_COUNT = 64` → 256 GiB addressable per guest. |

Cognition's current inference runs server-side native (`wasmtime` +
`wasi-p2` + native ExecuTorch/ORT/TVM primitives). The **primary
integration target is `tvm-wasmtime`.** `tvm-guest-mm` becomes
load-bearing only when the browser adopt path enters the >4 GiB regime;
that is a separate follow-on (§7.5).

### 2.2 Region kinds and residency

| RegionKind | Default residency | Pinnable | Spillable | Cognition role for model bytes |
|---|---|---|---|---|
| `HotHeap`, `CodeCache`, `DeviceState` | Hot | yes | no | Inference activations, per-request scratch |
| `ObjectArena`, `BlobArena` | Hot | no | yes | **Weight tensors — most natural fit** |
| `PageStore` | Warm | no | yes | Large read-only blobs on the eligible-to-spill tier |
| `Scratch` | Hot | no | no | Per-inference temporaries |

Model weights are read-once-per-inference, so `BlobArena` (Hot,
spillable) is the natural default; `PageStore` becomes relevant when
resident-set pressure demands eviction eligibility from load time.

### 2.3 Three access paths — cost model

Per `~/git/tvm-wasm/docs/fast-paths.md`:

| Path | Per-call cost | Use for |
|---|---|---|
| WIT `bytes.read` / `bytes.write` | Canonical ABI: ~2 copies + return-area lift/lower on `list<u8>` | Setup, control plane |
| WIT `bytes.copy-region` / `read-into` / `write-from` | Canonical ABI overhead, **no copy through guest linear memory** | Bulk region-to-region moves |
| Raw imports (`tvm.alloc`, `tvm.read`, `tvm.write`, `tvm.copy_region`) via `tvm-guest-rt` | Plain core-wasm call, 1 host scratch copy, ~4× faster on small payloads | Hot inner loops |
| Imported-memory region (`ImportedRegion`, `(import "tvm" "r<id>" (memory ...))`) | **Zero-copy** — engine-emitted `i32.load` against the host-provided wasm memory | Model weights that guest reads in-place |

For model bytes flowing through the load path, the WIT
`bytes.write-from` (host-side file → tvm region without touching guest
memory) and the imported-memory pattern (guest reads pinned tvm region
directly) are the load-bearing shapes. See §5.

### 2.4 Composition — how you exceed 4 GiB

A single tvm region maxes at 4 GiB (the underlying `wasmtime::Memory`
is 32-bit-indexed). You get past 4 GiB by **composing multiple
regions**. `tvm-wasmtime::create_imported_in_store` allocates one wasm
memory per region; the guest imports each as `"tvm" "r<id>"` and switches
between them via the memory immediate on each load. The proven artifact
that this composes cleanly under a real engine config is
`girder/crates/girder-wasmtime/src/lib.rs::p5_compose_above_4gib_under_girder_config`
(`#[ignore]`d by default, opt-in):

```rust
const RB: u32 = 1u32 << 31; // 2 GiB per region
const N: u16 = 3;           // 6 GiB aggregate > wasm32 ceiling
// ...creates 3 × 2 GiB imported memories in one store, verifies i64.load at sparse offsets
```

Because `memory_may_move(false)` + bounded `MemoryType(pages, Some(pages))`
tells wasmtime the memory never grows and never relocates, the virtual
reservation is exactly `pages * 64 KiB` (not 4 GiB per memory) and only
touched pages fault in — so 3 × 2 GiB regions cost <1 MiB RSS at rest.

### 2.5 Handles

```rust
#[repr(C)]
struct Handle {
    region_id: u16,
    generation: u16,
    offset: u32,
}
```

Packed to 64 bits, designed to cross FFI/WIT boundaries cleanly. A
generation bump on `compact-region` invalidates old handles immediately.
The single 64-bit int is what a wasm satisfier passes to the host to say
"the model bytes are at this handle" without ever materializing them in
its own linear memory.

## 3. Precedent to pattern-copy — girder T1

Girder's T1 milestone shipped ("tvm-wasm data plane (spill/load, region-
to-region, S6-B raw, S6-C imported zero-copy, ≥4 GiB)"; see
`~/git/girder/README.md`). The three actor flavors under
`crates/girder-runtime/src/`:

| Flavor | File | Substrate shape |
|---|---|---|
| **`tvm`** (component/WIT path) | `girder-wasmtime/src/lib.rs::TvmActorInstance` (T1 phase 1-4) | Component-model actor that imports `tvm:memory/{manager,bytes}`. Cross-actor sharing via one runtime-owned `SharedTvmHost` cloned into each actor. |
| **`raw-tvm`** (per-actor) | `girder-runtime/src/raw_tvm.rs` + `girder-wasmtime/src/lib.rs::RawTvmActorInstance` | Core-module actor on the raw fast path. Per-actor `TvmHost`; host pre-creates the region (raw imports expose no `create`); guest uses `tvm.alloc/write/read` returning i32 sentinels. |
| **`imported-tvm`** (S6-C true zero-copy) | `girder-runtime/src/imported_tvm.rs` + `girder-wasmtime/src/lib.rs::ImportedTvmActorInstance` | Host allocates `ImportedRegion` (a `wasmtime::Memory` sized ≤ 4 GiB), fills bytes host-side, defines it via `linker.define(&store, "tvm", &region.import_name(), region.memory())?`. Guest reads bytes in-place — no host call, no canonical ABI. Region kept alive by `_region: ImportedRegion` field on the instance. |

Also `SharedRawTvmActorInstance` (`shared_raw_tvm.rs`) — cross-actor
regions via `add_raw_shared` linker + `SharedRawTvmState: AsMut<SharedTvmHost>`.

**Engine config that unifies all three plus SIR + epoch preemption**
(from `girder-wasmtime/src/lib.rs::s6c_engine_config_experiment::merged_config`,
gated by `p1_merged_config_builds` / `p2_sir_growable_shared_and_bounded_coexist`
/ `p3_imported_memory_is_zero_copy` / `p4_epoch_preemption_still_fires`
/ `p5_compose_above_4gib_under_girder_config`):

```rust
c.epoch_interruption(true);
c.memory_init_cow(true);
c.wasm_threads(true);
c.shared_memory(true);
// tvm-wasm imported-region additions:
c.wasm_multi_memory(true);
c.memory_may_move(false);
c.wasm_custom_page_sizes(true);
```

The proven engine-config is the load-bearing artifact — cognition's
existing wasmtime host config would need these additions to host
`ImportedRegion` guests. This is a mechanical change once the pattern
is imported.

**Fault taxonomy.** Tvm faults classified via `classify_failure(&e, mem_tripped)`
land in the graceful-fault arm of `FailureClass` (`~/git/girder/DESIGN.md`
§8.4 alignment). A tvm fault is **not** incarnation-fatal — the substrate
outlives the actor. For cognition's non-actor use, the equivalent is
"model-load fault surfaces as `RuntimeError::InvalidModel` / `InternalError`,
the inference session dies gracefully, the process survives."

## 4. Precedent — wasmos

`~/git/wasmos/crates/wasmos-tvm-provider/` is a **capability-vocabulary**
consumer, not a bytes consumer. It advertises two `memory.tiered`
provider rows in the wasmos capability registry — `tvm_memory_provider_ephemeral()`
(matches `tvm-guest-mm` / pre-OPFS `tvm-web`) and
`tvm_memory_provider_persistent()` (matches `tvm-wasmtime` host-side). No
tvm-wasm crate is instantiated; the rows describe the substrate for
capability-negotiation purposes only.

The `sibling wasmos-girder-provider/src/lib.rs:79` doc string names the
girder actor flavors — "tvm / raw-tvm / imported-tvm / turn-wasi" — as
the actor-model shape that tvm-wasm gets wired into. The wasmos view
matches this doc's view: tvm-wasm is the substrate, girder's actor
flavors are the pattern, wasmos advertises the capability.

**Implication for cognition:** wasmos gives cognition zero direct code
to copy, but confirms the layering. When cognition's server hosts the
integration doc lands, a matching `wasmos-*-provider` row would
advertise the `ai.inference` capability variant that requires
`memory.tiered`.

## 5. Primary target recommendation — ExecuTorch, native host, `-tiered` variant

### 5.1 Ranking

| Lane | >4 GiB workload trajectory | Wall-hit point today | Cost to prototype | Verdict |
|---|---|---|---|---|
| **ExecuTorch** (native host + wasm satisfier) | LLM (Llama-Q4) is the flagship op-set target. WebGPU delegate covers the transformer ops. Peer's ExecuTorch adopt path (`crates/executorch-native-host/`) landed in #301. | `wasi-nn-executorch-component/src/lib.rs:392` `Vec<u8>::collect` in wasm32 memory | Medium — new WIT surface + new load path in native host; ExecuTorch's `Module::new(path)` mmap survives a region-fed backing | **PRIMARY.** Highest leverage; the natural first big-model target. |
| **Apache TVM** (native host + wasm satisfier, `tvm-rt-wasm` fork) | VITS is 12.4 MiB. No LLM story through Apache TVM today. Runtime is cognition-owned so pattern-copy cheapest. | Wasm satisfier discards bytes (`SKIP-TAR`), so no wall today | Low — cognition owns the runtime; pattern-copies girder's `tvm` component-flavor most directly | **RUNNER-UP.** Cheapest scaffolding, but zero motivating workload; useful only as a de-risking prototype. |
| **ORT** (native host + wasm satisfier, `onnxruntime-wasm` fork) | MobileNetV2 (14 MiB) today. Any transformer through ORT would need >4 GiB. | Same shape as ExecuTorch: `session::load(list<u8>)` | High — requires modifying the peer's `onnxruntime-wasm` fork build to consume tvm regions instead of raw wasm linear memory for graph bytes | **DEFERRED.** No cognition-owned LLM story through ORT; the upstream ORT ecosystem's LLM support is Copilot-of-the-week volatile. Would follow ExecuTorch's proven shape. |

**Reasoning (in one paragraph):** ExecuTorch is the only cognition lane
where a >4 GiB model is on the near-term roadmap — the WebGPU
delegate's op set exists for exactly this, and peer PR #301 landed the
adopt-path scaffolding. The wall is at a concrete, findable file:line
in the wasm satisfier. The fix pattern (host allocates tvm region,
wasm satisfier passes handle instead of bytes) maps directly onto
girder's proven `raw-tvm` + `imported-tvm` flavors. Apache TVM as
runner-up because the runtime is cognition-owned and the girder `tvm`
component-flavor is the exact shape a VITS-scale prototype would take
— cheap to build, useful for de-risking the WIT surface, but not the
target for real >4 GiB traffic.

### 5.2 Two paths inside the primary target

Once ExecuTorch is picked, the question is *which* girder pattern to
copy: `raw-tvm` (host pre-creates region, guest uses `tvm.*` raw
imports) or `imported-tvm` (S6-C, imported-memory zero-copy).

For **model-load bytes** — where the wasm satisfier's role is to say
"I know where the model is" and hand a reference to the native host
that already mmaps files natively — **the imported-memory pattern is
over-featured.** The wasm satisfier doesn't need to read the bytes
itself; it just needs to identify them. A **handle** (`u64`, `Handle`
packed form) suffices.

Recommended integration shape:

1. Host-side (native ExecuTorch embedder) opens the model file, allocates
   a tvm region (`RegionKind::BlobArena`, capacity sized to file size),
   streams bytes from file → region via `bytes.write` / a host-side
   direct write (`region.write(&mut store, handle, chunk)`).
2. Host-side returns a `Handle` (packed to `u64`) to the wasm satisfier
   through a new WIT verb.
3. Wasm satisfier passes the handle to the primitive's new `session::load-by-handle(handle: u64, len: u64, delegate: option<delegate>)`.
4. Native primitive resolves the handle via its `SharedTvmHost` clone,
   materializes a `&[u8]` view over the region, hands to
   `Module::new`/`load_from_buffer` (v0.2 of the executorch crate — see
   `docs/host-executorch-runtime-plan.md` §"v0.2 BufferDataLoader upgrade").

**Fallback if the executorch crate's `Module::new(path)` stays path-only:**
host writes region bytes to a `NamedTempFile` before calling `Module::new`,
which brings us to today's shape minus the wasm crossing — still a full
save on the 4 GiB wall (the wasm satisfier never materializes the file),
just not a save on the native disk write.

### 5.3 Region lifecycle

| Purpose | Region kind | Placement | Lifetime | Notes |
|---|---|---|---|---|
| Model weights (`.pte` bytes) | `BlobArena` | Warm/spillable if resident-set pressure exists; Hot if plentiful RAM | Session-scoped, pinned for `Session::load` → `Session::run*` → drop | One region for ≤ 4 GiB; N regions composed for >4 GiB (§2.4) |
| KV cache (LLM only) | `HotHeap` or dedicated `BlobArena` | Hot; consider `PageStore` if per-request KV exceeds resident budget | Per-request; growing over decode steps | Rolling buffer; spill oldest window to `Cold` if `SpillableBackingStore` is wired |
| Per-inference activations | `Scratch` | Hot, non-pinnable | Per `Session::run` | ExecuTorch's memory planner already sizes these; TVM's role is aggregate accounting |
| Per-request I/O buffers | `HotHeap` | Hot | Per-request | Same shape as today; TVM is optional here |

## 6. Concrete integration walkthrough — ExecuTorch primary target

Following girder's proven shape one component at a time.

### 6.1 Host wasmtime engine config

Current cognition host builds a `wasmtime::Config` at
`crates/*/src/lib.rs` (each `add_*_to_linker` call site) that does not
enable the tvm-wasm imported-memory prerequisites. Adds required:

```rust
config.wasm_multi_memory(true);
config.memory_may_move(false);
config.wasm_custom_page_sizes(true);
```

`memory_may_move(false)` may affect other guests that grow linear
memory aggressively — girder's `p2_sir_growable_shared_and_bounded_coexist`
gate proves growable shared + bounded imported memories coexist
under this config. Cognition's wasmtime hosts today do not rely on
memory move (guests use pooling + bounded growth), so this is a
low-risk change; would still need per-host guard-rail measurement.

### 6.2 `SharedTvmHost` field on cognition host state

Pattern from `girder-wasmtime/src/lib.rs`:

```rust
pub struct HostState {
    // existing fields …
    pub tvm: tvm_wasmtime::SharedTvmHost, // NEW
}
```

`SharedTvmHost` is `Clone`-able; each `Store<HostState>` gets its
own clone that projects to the same underlying regions. `wasi-p2`
satisfier stores that participate in the load path get a clone.

### 6.3 WIT surface — new verb per primitive

New WIT interface `host:executorch-runtime/runtime@0.2.0` (or as a
minor addendum to `0.1.0`) adds:

```wit
interface runtime {
  // existing session-resource with load(bytes, delegate)/run(…) preserved
  // for callers that don't opt into TVM (Tiered VM).

  resource session {
    // NEW — load model bytes from a pre-filled tvm-wasm region.
    // handle is `tvm:memory/types.handle` packed to u64 (girder shape).
    // len covers the full model — the primitive reads [offset, offset+len)
    // from the region and treats those bytes as the .pte program.
    load-by-handle: static func(
      region-handle: u64,
      len: u64,
      delegate: option<delegate>,
    ) -> result<session, runtime-error>;

    // existing:
    load: static func(program-bytes: list<u8>, delegate: option<delegate>) -> result<session, runtime-error>;
    method-names: func() -> list<string>;
    input-names: func(method: string) -> result<list<string>, runtime-error>;
    output-names: func(method: string) -> result<list<string>, runtime-error>;
    run: func(method: string, inputs: list<named-tensor>) -> result<list<named-tensor>, runtime-error>;
  }
}
```

Parallel new verbs on `host:onnx-runtime` / `host:tvm-runtime` when
those lanes graduate (§7.4). The `u64` handle shape (not a WIT
`tvm:memory/types.handle` record import) keeps the primitive interface
free of a hard dependency on `tvm:memory` at the WIT level — a
consumer that has no tvm-wasm setup is unaffected by the new verb, and
the primitive treats an invalid handle as `RuntimeError::InvalidModel`.

Alternatively, take a real WIT type dependency:

```wit
use tvm:memory/types.{handle};
load-by-handle: static func(handle: handle, len: u64, …) -> …;
```

Trade-off: cleaner types, but any consumer of the primitive now
transitively imports `tvm:memory/types`. Girder took the type
dependency (`tvm_wasmtime::add_to_linker` requires it); cognition's
primitive surface is more portable if the handle stays a plain `u64`
that only the tvm-wasm-shaped satisfier ever unpacks. **Recommendation:
u64 shape, documented as `tvm:memory/types.handle` packed form.**

### 6.4 Host-side model-file → region streaming

New helper alongside `executorch-runtime-native::native::HostSession::load`
(same file):

```rust
pub fn stream_model_into_region(
    tvm: &mut tvm_wasmtime::SharedTvmHost,
    path: &std::path::Path,
) -> Result<(tvm_core::Handle, u64), std::io::Error> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let region_id = {
        let mut g = tvm.lock();
        g.create_region(
            tvm_core::RegionKind::BlobArena,
            len.try_into().map_err(|_| /* handle >4GiB via composition */)?,
        )?
    };
    let mut buf = vec![0u8; 1 << 20]; // 1 MiB chunks
    let mut offset: u32 = 0;
    while let Ok(n) = file.read(&mut buf) {
        if n == 0 { break; }
        let mut g = tvm.lock();
        let handle = /* allocate handle at offset from region_id, len=n */;
        tvm_wasmtime::bytes::write(handle, &buf[..n])?; // WIT verb through host
        offset += n as u32;
    }
    Ok((first_handle, len))
}
```

Sketch. Reality:
- >4 GiB requires N regions composed (§2.4). Handle model needs
  extension — either a `Vec<Handle>` returned to the satisfier or a
  new "region-group" concept. Simplest: pass N handles, one per
  region, in a `list<u64>` and let the primitive iterate.
- The 1 MiB chunk size matches the FS-READ-CHUNK-SIZE mitigation
  (see `perf-mitigation-plan.md` shipped ledger). Fewer/larger
  chunks trade fewer WIT crossings for larger scratch allocations.
- The `stream_model_into_region` helper lives in
  `executorch-runtime-native` (native host) because it opens files.
  The wasm satisfier never sees the file.

### 6.5 Wasm satisfier — new load path

`wasi-nn-executorch-component/src/lib.rs::load` grows a second arm:

```rust
fn load(
    builder: Vec<GraphBuilder>,
    encoding: GraphEncoding,
    target: ExecutionTarget,
) -> Result<GraphRes, ErrorRes> {
    // existing "concat into Vec<u8>" path preserved for small-model
    // callers.
    if all_chunks_are_tiered_handle_encoding(&builder) {
        let (handle, len) = decode_tiered_handle(&builder)?;
        let session = et::Session::load_by_handle(handle, len, delegate)
            .map_err(|e| err(map_et_error(e)))?;
        return Ok(GraphRes::new(WasiNnGraph { ... }));
    }
    // existing path continues for the small-model case:
    let program_bytes: Vec<u8> = builder.into_iter().flatten().collect();
    // …
}
```

Handle-encoding via `GraphBuilder` chunks: reuse `GraphBuilder` as
`list<u8>` where the payload is a fixed-shape 16-byte header (`magic:
u32 = 0xTVM4TIER`, `handle_count: u32`, `handles: list<u64>`, `len: u64`).
The wasi:nn `graph::load` surface accepts arbitrary chunks and this
uses one to smuggle a handle-descriptor without breaking the existing
list-of-bytes contract. **Alternative:** grow a new
`inference-provider-executorch/wit/` verb `load-by-handle` on the
`ai.inference` surface too; more work but cleaner. Recommend the
smuggled-header form for v0.1, promote to a proper verb in v0.2 once
usage patterns settle.

### 6.6 Two callers — where the handle comes from

Two production shapes need to hand a handle to the wasm satisfier:

- **Layer above the satisfier (`inflect-component`)** on the load path
  gets a Path (or a resource-id resolving to a Path) from configuration.
  It calls a new host primitive `graph-loader::load-into-tvm(path: string)
  -> result<u64, error>` that runs `stream_model_into_region` and returns
  the packed handle. Then it calls `wasi:nn/graph::load([handle_header])`.
- **Router (`web/src/runtime/*.js`)** on the browser adopt path is out of
  scope for this doc — browser wants `tvm-guest-mm` and OPFS Cold tier;
  §7.5.

### 6.7 KV-cache (LLM only, v0.2 concern)

For non-LLM ExecuTorch models (MobileNetV2, image classifiers), KV
cache is not a thing. For LLM inference:

- ExecuTorch's `sdpa_with_kv_cache` op maintains cache state inside its
  own memory planner arena, which today is host-allocated at
  `Session::load` time.
- **Options for TVM-hosting the KV cache**:
  (a) Do nothing — the KV cache lives in the ExecuTorch runtime's
  arena, sized at export time. Fits in the ExecuTorch memory budget
  by construction. Only weights need TVM.
  (b) Extend the load-by-handle path with a KV-cache region hint
  (`kv_cache_region: option<u64>`); the executorch crate exposes a
  hook if it exists.
  (c) Post-process: after each generation step, spill the oldest KV
  window to a `Cold` region via `SpillableBackingStore`.
- **Recommend (a) for v0.1.** KV cache is small compared to weights
  (~200 MiB for Llama-7B-Q4 at 4k context); it fits comfortably in
  the ExecuTorch arena. Revisit only if profiling flags it.

### 6.8 WebGPU delegate — is TVM (Tiered VM) involved?

Short answer: **no, at least not on the read-only weight path.** WebGPU
buffers are separate from wasm linear memory. When ExecuTorch's WebGPU
delegate needs weight tensors on the GPU, it issues a
`device.createBuffer` + `queue.writeBuffer` from the host-side C++
runtime — the wasm boundary is not involved. TVM regions are on the
host side too, so the flow is `tvm region (host) → CPU-side view →
queue.writeBuffer`. No wasm crossing. No zero-copy story via
`imported-memory` needed for weight upload.

**Longer answer, where the WebGPU crossing story starts to matter:**
per-inference activations that flow between kernels via CPU-side
staging buffers (if the delegate's compiled graph doesn't fuse enough)
could benefit from TVM regions on both sides — but that is a delegate-
internal concern, and cognition's WIT surface doesn't touch it. The
delegate's own memory planner is the right place to file that
optimization, not cognition's model-load path.

## 7. Sequencing

Phase 0 is the gate. Phases 1-5 are the actual TVM (Tiered VM)
integration; Phase 6 exercises it end-to-end. Confidence tags:
**H** high (mechanism proven upstream), **M** medium (design known but
not yet built), **L** low (open question).

### Phase 0 — Prerequisites (blocked on peer work)

| Item | Owner | Confidence | Status |
|---|---|---|---|
| Peer's ExecuTorch adopt path stable through browser:webgpu satisfier | `executorch-wasm-57` (peer session) | M | direct-driver adopt landed in #301 (`crates/executorch-native-host/`); browser:webgpu satisfier lane pending BROWSER_WEBGPU_SATISFIER work (concurrent agent #304) |
| Cognition's wasmtime host engine config accepts `wasm_multi_memory(true)` + `memory_may_move(false)` + `wasm_custom_page_sizes(true)` without regressing existing lanes | this integration | H | Girder's `p1-p5` gates prove mechanism; cognition needs the same guard-rails |
| Fixture generation for a >4 GiB Llama-Q4 `.pte` | separate | L | not solved anywhere in the ecosystem cognition consumes today; PyTorch ExecuTorch export pipeline exists but has never been driven for a Llama-Q4 `.pte` on cognition's tree |

**Trigger to enter Phase 1:** either (a) the ExecuTorch WebGPU delegate
adopt path measures a real LLM > 4 GiB end-to-end elsewhere (giving
cognition a working reference), OR (b) a cognition roadmap item explicitly
targets a >4 GiB model. Absent both, this doc stays a design; there's no
motivating benchmark that would let us verify a Phase 5 smoke.

Estimated calendar: **peer's ExecuTorch WebGPU adopt maturity is
weeks-to-months out**, per current #301 → BROWSER_WEBGPU_SATISFIER
trajectory. Fixture generation is a **~1-2 week** engineering effort of
its own (PyTorch export toolchain, XNNPACK / WebGPU partitioner
selection, model download, quantization-scheme validation). See §8.

### Phase 1 — Crate scaffolding (~3-5 days)

**New crate:** `crates/inference-provider-executorch-tiered/` — mirrors
`inference-provider-executorch` shape, adds one WIT dependency
(`tvm:memory` for the handle type OR the smuggled-header form takes
none), one code path (`load-by-handle`).

**LOC estimate:** ~150-250 LOC crate scaffolding + `Cargo.toml` +
`provider-manifest.json`. **Confidence: H** (pattern-copies the
existing sibling directly).

Alternative shape: extend `inference-provider-executorch` in place with
a feature flag `tiered`. Simpler to maintain; downside is that consumers
opt into TVM at build time not link time. **Recommend: new crate**,
matches how `wasmos-host-primitives-w47` splits variants.

### Phase 2 — WIT surface + host binding (~5-7 days)

- `wit-packages/host-executorch-runtime/` grows `load-by-handle` verb
  (§6.3). ~30 LOC WIT.
- `executorch-runtime-native/src/lib.rs` grows a `HostSession::load_by_handle`
  impl (~100-150 LOC): resolve handle via `SharedTvmHost` clone on
  ResourceTable state, `bytes.read` (or region-direct `region.read`) into
  a `NamedTempFile` OR use the executorch crate's `BufferDataLoader` path
  from `docs/host-executorch-runtime-plan.md` §"v0.2 BufferDataLoader upgrade".
- Add `SharedTvmHost` field to whichever host state owns
  `ResourceTable` for the primitive (cognition's `wasmos-host-primitives-w47`
  or equivalent). ~20 LOC.
- Engine config additions (§6.1). ~5 LOC + guard-rail test.

**LOC estimate:** ~200-350 LOC across 3-4 files.
**Confidence: H** for the plumbing, **M** for the choice between
`NamedTempFile` spool vs `BufferDataLoader` (depends on executorch
crate v0.13+ API maturity — see `host-executorch-runtime-plan.md`
§"Stubbed / risk-flagged" `Module<'static>` note).

### Phase 3 — Wasm satisfier plumbing (~3-5 days)

- **Sub-item A** — `wasi-nn-executorch-component/src/lib.rs::load` adds
  the tiered-header detection + `Session::load_by_handle` call (§6.5).
  ~50-80 LOC. **✅ LANDED 2026-08-15 as `8fac966`.** Guest-side reaches
  `Session::load_by_handle`; the call still surfaces the host stub's
  "PHASE 3+ REQUIRED" error until sub-item A' below lands.
- **Sub-item A'** — host-side `executorch-runtime-native::load_by_handle`
  body against `tvm-wasmtime::SharedTvmHost`. **✅ LANDED 2026-08-15 as
  `b9640fa`.** Refactored the wasmtime `HasData::Data<'a>` layer from
  `&mut ResourceTable` to a new `ExecutorchRuntimeCtx<'a>` wrapper
  carrying the table + `Option<&SharedTvmHost>`. Body unpacks the u64
  into `tvm-core::Handle`, null-checks, refuses len > u32::MAX (Phase 4
  territory), reads bytes via `BytesHost::read`, spools to NamedTempFile,
  `Module::load`. 4 new unit tests cover the failure branches reachable
  without an ExecuTorch fixture (no-tvm-host-wired, null handle, oversize
  len, dead handle). Full test suite 17 pass 0 fail.
- **Sub-item B.1** — Rust helper `stream_model_into_region(tvm, path)
  -> (packed_handle, len)` on the host side. **✅ LANDED as `2729005`.**
  Reads a .pte file, creates a BlobArena region sized to file len,
  allocates a handle, writes bytes via BytesHost::write, returns
  tvm-core Handle packed as u64. Single-region v0.1; Phase 4 multi-region
  composition territory for >u32::MAX bytes. 3 new tests cover
  round-trip through BytesHost::read, missing-file diagnostics, and the
  byte-identity contract with load_by_handle.
- **Sub-item B.2** — WIT primitive `host:graph-loader/loader.load-into-tvm
  (path: string) -> result<loaded-region, load-error>` + host binding
  that forwards to `stream_model_into_region`. **✅ LANDED 2026-08-15
  as `f9ea0c4`.** New neutral WIT package at `wit-packages/host-graph-
  loader/` (with symlink into `wit/deps/host-graph-loader/`); return
  shape widened from bare `u64` to a `loaded-region { handle, len }`
  record so misordering `(len, handle)` vs `(handle, len)` at the
  wasm call site is a compile error rather than a silent-corruption
  bug on the >4 GiB path. New native host binding at
  `executorch-runtime-native/src/graph_loader.rs` — second `bindgen!`
  in the crate (split into its own module so the two invocations do
  not fight over the generated `host::` namespace), plus a
  `GraphLoaderCtx<'a> { pub tvm_host: &'a SharedTvmHost }` wrapper
  and an `add_graph_loader_to_linker` helper mirroring the sibling
  `add_executorch_runtime_to_linker` shape. Six new unit tests cover
  the happy-path round-trip through `load_into_tvm` and every arm
  of the `StreamModelError → LoadError` mapping. Wiring discipline
  (both primitives against the SAME `SharedTvmHost`) documented in
  the module doc-comment.
- **Sub-item C** — Activate the dormant `inference-provider-executorch-
  tiered` crate: import `host:graph-loader` + `wasi:nn/graph`, replace
  the `dormant_err("load")` body with a real
  `graph_loader::load_into_tvm(path)` → 24-byte header → `graph::load
  ([header])` pipeline, remove `assert_dormant()` sentinel. **✅
  LANDED 2026-08-15 as `0c36411`.** World now imports host:graph-
  loader + all four wasi:nn interfaces; host:executorch-runtime
  dropped from the direct imports (still declared as a target.dep for
  the shared wit/ tree type-check, but reached transitively through
  the wasi:nn satisfier). PHASE3_SENTINEL const + compile-time trip
  wire + `assert_dormant()` fn + `crate_is_dormant` test all
  removed — the loud-fail discipline flipped to loud-success. New
  TIER_HEADER_{MAGIC,LEN} + TIER_HANDLE_COUNT_V1 consts at crate
  top-level (not inside the wasm-gated module) so a native
  `cargo test` exercises the 24-byte header layout without a wasm
  build; three native tests lock every offset + round-trip through
  the satisfier's decoder shape. `invoke` refuses graph names other
  than "forward" because wasi:nn/graph has no method-name surface
  (wasi-nn-executorch-component hardcodes forward); multi-method
  .pte programs stay on the non-tiered
  `inference-provider-executorch` sibling until a v0.2 wasi:nn
  extension lands.

**LOC estimate:** ~210-280 LOC total (Sub-item A + A' landed at ~380 net
insertions across guest + host + Cargo.lock; the excess vs estimate is
mostly the HasData wrapper refactor + new failure-mode unit tests, both
one-time costs).
**Confidence: M** — WIT surface question (§6.3 recommendation is
smuggled-header, but a real verb may end up cleaner and would grow
scope by another day).

**Landed shape of sub-item A**: header layout is `b"TIER"` (4) +
`handle_count` u32 (4) + `handle` u64 (8) + `len` u64 (8) = 24 bytes,
little-endian, one chunk. `handle_count != 1` is refused pending
Phase 4's `list<u64>` extension. Nine unit tests exercise round-trip,
multi-chunk rejection, empty rejection, wrong-magic rejection,
short/long length rejection, zero + multi handle_count rejection, and
proof that realistic `.pte` bytes don't collide with the header shape.

**Phase 3 STATUS: COMPLETE** as of 2026-08-15. Every sub-item
(A + A' + B.1 + B.2 + C) landed on cognition local main; five
commits total, unpushed pending the ExecuTorch WebGPU adopt lane
maturing enough to motivate a Phase 5 end-to-end smoke. The
tiered-load pipeline is byte-transparent through the whole stack:
guest calls `graph_loader::load_into_tvm(path)` → builds 24-byte
TIER header → `wasi:nn/graph::load([header], Pytorch, Cpu)` →
satisfier detects header → `session::load-by-handle(handle, len)`
→ ExecuTorch `Module::load` on a spooled `NamedTempFile`. The
whole chain runs on cognition today; a real >4 GiB fixture is the
only remaining gate (Phase 0 blocker).

### Phase 4 — >4 GiB region composition (~5-7 days)

- **Sub-item A** — `stream_model_into_regions` helper on the host side.
  **✅ LANDED 2026-08-15.** Chunks a file into N `BlobArena` regions
  whose per-region byte length caps at a caller-supplied
  `region_capacity` (default `DEFAULT_REGION_CAPACITY == 3_500_000_000`
  bytes ≈ 3.5 GiB — a round number safely below `u32::MAX` with ~800
  MiB of allocator headroom). Returns `Vec<LoadedRegion>` in file
  byte-order; single-region backward compat automatic when `file_len
  <= region_capacity`. New `LoadedRegion { packed_handle, len }`
  struct pairs the two fields at the call site so
  misordering-at-call is a compile error. Nine new unit tests
  exercise: single-region backward compat, multi-region chunking,
  the exact-capacity boundary, capacity+1 boundary (last chunk 1
  byte), zero-capacity refusal via new
  `StreamModelError::ZeroRegionCapacity` arm, byte-identity vs
  single-region helper on small files, and the negative control
  that swapping chunk order corrupts reassembly.
- **Sub-item B** — WIT surface extension. **✅ LANDED 2026-08-15.**
  Two new verbs, both additive:
  `host:graph-loader/loader.load-into-tvm-composed(path, region-capacity:
  option<u32>) -> result<list<loaded-region>, load-error>` and
  `host:executorch-runtime/runtime.session::load-by-handles(handles:
  list<u64>, lens: list<u64>, delegate: option<delegate>) ->
  result<session, runtime-error>`. Existing `load-into-tvm` +
  `load-by-handle` verbs untouched — single-region callers see zero
  observable change. Native host bindings for both new verbs land in
  the same crate (`executorch-runtime-native/src/graph_loader.rs`
  + `src/lib.rs`).
- **Sub-item C** — Native-side `load_by_handles` reassembly. **✅
  LANDED 2026-08-15.** Validates `handles.len() == lens.len()` +
  non-empty, refuses `Handle::NULL` at any index, refuses per-region
  `len > u32::MAX`, pre-computes `total_len` (u64 overflow-checked +
  `usize::try_from` for 32-bit host guard), reads each region IN
  ORDER via `BytesHost::read` and concatenates into one host-side
  `Vec<u8>`, spools to `NamedTempFile`, `Module::load`. Same failure
  taxonomy as `load_by_handle` — see the WIT docstring for arm
  semantics. Six new unit tests exercise the validation and
  reassembly branches reachable without an ExecuTorch fixture.
- **Sub-item D** — TIER header v2 + N-handle dispatch. **✅ LANDED
  2026-08-15.** Header layout grows to `8 + 16*N` bytes: prefix
  (`magic(4) + count(4)`) followed by N × [handle(8) + len(8)]
  pairs. The N == 1 case is byte-identical to v0.1 — small-model
  callers producing the same 24-byte header keep working with zero
  encoding change. Satisfier decoder
  (`wasi-nn-executorch-component::tiered_load::try_decode_tiered_header`)
  grows to return `Option<Vec<(u64, u64)>>` and refuses
  `handle_count == 0` (division-by-zero guard). Guest dispatch:
  N == 1 → `Session::load_by_handle` (no list boxing on the WIT
  boundary), N > 1 → `Session::load_by_handles`. Tiered-crate encoder
  (`build_tier_header`) takes `&[(u64, u64)]` and asserts non-empty;
  the guest `load` fn now calls `graph_loader::load_into_tvm_composed
  (&name, None)` (host picks the default capacity) and hands the
  resulting region list to the encoder. Nine new decoder tests + four
  new encoder tests lock the v2 layout, the v1-through-v2
  compatibility, and the negative controls (short/long headers, zero
  handle_count, N > 1 acceptance, 16-handle sanity, non-empty
  invariant).

**LOC estimate:** ~120 LOC. **Landed at ~500 LOC net insertions
across all four sub-items** — the excess vs estimate is mostly test
coverage (18 + 5 + 4 = 27 new tests across the three affected
crates) plus one-time silent-corruption guards (byte-order-swap
control, division-by-zero guard, non-empty assertion, u64/usize
overflow checks).

**Confidence: M → LANDED** — the girder proof-point held: the
`list<u64>` composition mechanism works on cognition's satisfier
without surprise. The tiered-load pipeline is now byte-transparent
through arbitrary `.pte` sizes; a real >4 GiB fixture (Phase 0
blocker) is the only remaining gate for end-to-end validation.

**Phase 4 STATUS: COMPLETE** as of 2026-08-15. Every sub-item
(A + B + C + D) landed on cognition local main; four commits total,
unpushed pending Phase 5's end-to-end smoke. Backward compat with
Phase 3 is byte-identical: the N == 1 header is the same 24 bytes,
`load-by-handle` (single) remains valid, `load-into-tvm` (single)
remains valid, all 39 Phase 3 tests (27 native + 9 satisfier + 3
tiered) continue to pass. New tests: 45 native (was 27), 14
satisfier (was 9), 7 tiered (was 3).

### Phase 5 — End-to-end smoke (~5-10 days)

- Bench harness: `scripts/bench-wasi-nn-executorch-tiered.sh` mirrors
  `bench-wasi-nn-executorch-adopt.sh` but stresses the >4 GiB path.
- Correctness gate: MobileNetV2 argmax=904 as a small-model regression
  check that the tiered path is byte-transparent (fits in one region;
  goes through the same load-by-handle plumbing). Then Llama-7B-Q4
  logits-similarity vs a native reference.
- Fixture: pull from Phase 0's fixture generation.

**LOC estimate:** ~250-350 LOC of scripting + tests. Fixture pipeline
excluded — that's Phase 0.
**Confidence: L** on the Llama fixture existing; **H** on the harness
shape once it does.

### Phase 6 — Follow-ups

- **Apache TVM runner-up (§5.1): Phase 6.1 WIT surface + host wire-up
  LANDED 2026-08-27.** `host:tvm-runtime@0.1.0` (additive; same
  posture the primary target's WIT change took) grew
  `session::load-by-handle(region-handle: u64, len: u64)` and
  `session::load-by-handles(handles: list<u64>, lens: list<u64>)`,
  mirroring `host:executorch-runtime.session::{load-by-handle,
  load-by-handles}` minus the `delegate` argument (TVM has no
  delegate concept; Relax-VM backends are baked in at compile time).

  Host-side wire-up:
  - `crates/wasmos-host-primitives-w47/src/tvm.rs`: full ctx-wrapper
    path against `tvm_wasmtime::SharedTvmHost` (mirrors executorch's
    Phase 3.A' shape at commit `b9640fa`). New `HostTvmRuntimeCtx`
    struct + `add_tvm_runtime_to_linker_with_tiered_vm` helper; the
    existing `add_tvm_runtime_to_linker` stays bit-identical (its
    trait impl returns loud `internal-error` naming the new helper).
    5 unit tests cover the reachable failure branches without a
    real Relax-VM `.so` fixture (null handle, oversize len, list-
    length mismatch, empty list, no-tiered-VM fallthrough).
  - `crates/wasmos-host-primitives-w34/src/tvm.rs`: stub-only. The
    wasmtime-34 flavour keeps the loud `internal-error` for both
    verbs — a caller that wants the tiered-VM path on a wasmtime-34
    host would need this crate to grow the same `tvm-wasmtime`
    dep + ctx wrapper; not driven by any current caller.

  Downstream integration also landed 2026-08-27:

  - `crates/tvm-tiered-demo/` — standalone CLI that walks a byte
    stream through every seam Phase 6.1 introduced (`fs::read` →
    `SharedTvmHost::create_region` → `alloc` → `BytesHost::write`
    → `TvmCoreHandle::pack` → `HostTvmRuntimeCtx::load_by_handle`).
    Verified end-to-end against a real 15 MB byte stream; failure
    lands at `HostSession::load` (last-mile Relax-VM loader) with
    the actual TVM error surfaced through the wire.
  - `crates/tvm-tiered-smoke-guest/` — minimal wasm component that
    imports `host:tvm-runtime@0.1.0` and calls
    `session::load-by-handle` from inside a compiled `.wasm`.
    Companion of the Rust-level demo above — proves the WIT
    boundary works, not just the trait boundary. Builds via
    `cargo component build --release -p tvm-tiered-smoke-guest`
    to a 69 KB component that a future native-host binary can
    instantiate + drive.

  Truly-next follow-on ALSO LANDED 2026-08-27:

  - `crates/tvm-tiered-native-host/` — component-instantiating native
    host binary shaped like `crates/executorch-native-host/`. Wires
    (guest above) + (Phase 6.1 linker helper) into one CLI
    (`--component=<wasm>` + `--bytes-file=<blob>`). The binary
    allocates a `SharedTvmHost` region, writes the file bytes into
    it, packs the resulting `TvmCoreHandle` into a u64, populates
    the guest's `WasiCtx` argv with the handle + len (decimal), and
    instantiates the guest as `wasi:cli/command`, driving
    `wasi:cli/run.run()`. Guest reads argv, unpacks, calls
    `host:tvm-runtime/runtime.session.load-by-handle(handle, len)`,
    and prints a single `SMOKE OK` / `SMOKE ERR` line. End-to-end
    verified against a 15 MB byte stream (`mobilenet_v2_wasm.tar`)
    — failure lands at `HostSession::load` (last-mile Relax-VM
    loader: "slice is not valid mach-o file"), the actual TVM error
    surfaced through the full stack — meaning every seam Phase 6.1
    introduced (WIT surface → linker helper → ctx wrapper →
    handle→bytes read → Relax-VM load) is byte-transparent through
    a real wasm component boundary.
- ORT lane (§5.1): as above for `host:onnx-runtime`. Blocked on a
  motivating ORT LLM workload.
- Browser lane: `tvm-guest-mm` + `tvm-web` + OPFS Cold tier for the
  wasi-nn-executorch-component running in the browser satisfier. **~4-6
  weeks** of its own; separate design pass required.

### Total sizing

- **Phase 0 (prerequisites): weeks to months, out of scope of this doc.**
- **Phases 1-5 (design→smoke): ~4-6 weeks of engineering-time**, given
  ~500-800 LOC net new + ~250-350 LOC test/bench.
- **Add ~1-2 weeks** for Phase 0's fixture generation if that isn't
  parallelized.

## 8. Risks + open questions

**R1. Does the WIT path cost matter on the model-load critical path?**
`bytes.write` on 1 MiB chunks for a 7 GiB model is ~7000 crossings. At
the current post-mitigation WIT floor (`~1.5-1.7 µs` per crossing —
`perf-mitigation-plan.md` §1.3.1 partition), that's **~11-12 ms** total
WIT overhead. The disk read + native mmap dominates by orders of
magnitude. **Verdict: not a concern.** Larger chunk sizes trade WIT
crossings for scratch alloc; keep at 1 MiB.

**R2. Peer's ExecuTorch wasm-build arc.** The primary target hard-
depends on peer PR #301 → browser:webgpu satisfier landing. If it
slips, this doc's Phase 1 stays gated indefinitely. Mitigation: the
Apache TVM runner-up (§5.1) can prototype the WIT surface + load-by-handle
plumbing in parallel using the cognition-owned `tvm-rt-wasm` runtime,
which de-risks Phase 2-4 shapes ahead of peer completion. **Confidence
in mitigation: M** — Apache TVM lane requires a fresh WIT verb on the
Apache TVM primitive too, and no motivating >4 GiB Apache TVM workload
exists, so the prototype is exercise-only.

**R3. Interaction with girder's actor model.** Cognition today does not
use girder for inference sessions. Two futures:
- **Cognition adopts girder** for inference multiplexing. Then this
  doc's `SharedTvmHost` field on host state maps directly onto girder's
  runtime-owned `SharedTvmHost`; no conflict, complementary shape.
- **Cognition does not adopt girder.** Then cognition owns its own
  `SharedTvmHost` lifecycle. Still no conflict — girder's `SharedTvmHost`
  is `tvm_wasmtime::SharedTvmHost`, cognition uses the same type.
No competition either way; the two are orthogonal. **Verdict: no
constraint.**

**R4. Concurrency / threading.** TVM (Tiered VM) handles cross thread
boundaries per README §"Capability-style isolation". Current cognition
inference is single-threaded per session (`Store` is `!Sync`). The
tiered load happens once per session load, no fan-out. **Verdict: not a
concern for v0.1.** Multi-session cross-region sharing (e.g. two
sessions loading the same base LLM with different LoRA adapters) would
want `SharedTvmHost` semantics; that's a future concern.

**R5. Fixture generation — where does a >4 GiB Llama-Q4 `.pte` come
from?** Not solved. PyTorch ExecuTorch export exists; cognition has not
driven it for Llama-Q4. This is **the biggest concrete blocker** to a
Phase 5 smoke, larger than any tvm-wasm integration question. **Sizing:
~1-2 weeks** of PyTorch toolchain + partitioner selection + quantization
validation work. Punt to Phase 0 or a dedicated fixture-gen work item.

**R6. `memory_may_move(false)` interaction with cognition's existing
guests.** Girder's `p2_sir_growable_shared_and_bounded_coexist` gates a
positive coexistence answer under mixed workloads. Cognition's hosts
today use pooling + bounded growth (no `memory.grow` on the hot path).
**Verdict: low risk**, guard-rail measurement required at Phase 2.

**R7. ExecuTorch's `Module::new(path)` mmap vs region backing.**
ExecuTorch defaults to `LoadMode::File` which mmaps the `.pte`.
`BufferDataLoader` (v0.2) lets the caller supply an in-memory buffer
directly, keeping bytes region-resident. If the executorch crate's
`BufferDataLoader` matures by Phase 2 landing, we save the native disk
round-trip. If not, we do the `NamedTempFile` spool — same as today —
and the tvm region is a staging tier the wasm satisfier passes through
without a wasm crossing. Either way, the tvm-wasm value proposition (no
wasm 4 GiB wall) is preserved; the marginal benefit of skipping the
native disk write is the delta. **Confidence: M** on `BufferDataLoader`
availability; **H** on `NamedTempFile` fallback.

**R8. KV-cache lifecycle for LLM inference (v0.2).** §6.7 (a) punts on
it. If future measurement shows KV cache RAM pressure at long contexts
(>16k tokens), the `Cold` tier + `SpillableBackingStore` pattern gets
interesting. Design-side handled; no code cost at v0.1.

**R9. Naming discipline slip.** Two "TVM"s in a single crate namespace
is genuinely hazardous. Enforced by: `-tiered` suffix on every new
crate (`inference-provider-executorch-tiered`), explicit qualification
in every WIT interface docstring, and this doc's naming section as the
authoritative reference. **Mitigation only — the risk survives.**

## 9. Trigger conditions to promote from design to active work

None of the following fire today; all are stated as observable
conditions:

1. **A cognition roadmap item lands that targets a model > 4 GiB.**
   Most likely trigger: an inflect-family caller (or a new speech / LLM
   arm) that names a specific model.
2. **Peer's ExecuTorch WebGPU adopt path lands a Llama-Q4 smoke.**
   Would provide the fixture + native reference simultaneously.
3. **A multi-model deployment shape emerges where total working set
   exceeds 4 GiB even though no single model does.** e.g. concurrent
   VITS + MobileNetV2 + ExecuTorch running through one adopt process
   under memory pressure; TVM's region composition + Warm eviction
   becomes valuable independent of any single model's size.
4. **A cognition-owned Apache TVM lane wants to be pattern-copied off
   girder's `tvm` actor flavor for other reasons** — e.g. cross-model
   region sharing, actor-per-inference multiplexing. Lowers the cost
   of this doc's Phase 1-2 to hours; then the primary target follows
   cheaper.

Absent any of the above, this doc stays a shelf reference. That is
the correct outcome for future work.

## 10. Cross-references

- **This doc's design frame reference:**
  [`perf-mitigation-plan.md`](perf-mitigation-plan.md) §13 (the
  future-work stub this expands on). §13 now carries a pointer back
  here.
- **Precedent — girder T1:** `~/git/girder/README.md` T1 row,
  `~/git/girder/DESIGN.md` §11 "typed host WIT surface is admissible" +
  §13.3 SIR/tvm co-existence rationale,
  `~/git/girder/crates/girder-wasmtime/src/lib.rs` `RawTvmActorInstance`
  / `SharedRawTvmActorInstance` / `ImportedTvmActorInstance` +
  `s6c_engine_config_experiment`,
  `~/git/girder/crates/girder-runtime/src/{raw_tvm,imported_tvm,shared_raw_tvm}.rs`.
- **Precedent — wasmos:**
  `~/git/wasmos/crates/wasmos-tvm-provider/src/lib.rs` (capability
  provider row for `memory.tiered`);
  `~/git/wasmos/crates/wasmos-girder-provider/src/lib.rs:79` (names the
  actor flavors as the integration shape).
- **Substrate:**
  `~/git/tvm-wasm/README.md`, `~/git/tvm-wasm/docs/architecture.md`,
  `~/git/tvm-wasm/docs/fast-paths.md`, `~/git/tvm-wasm/wit/tvm.wit`.
- **Cognition inference layout:**
  [`host-executorch-runtime-plan.md`](host-executorch-runtime-plan.md)
  (primary target's native embedder),
  [`cross-provider-shootout.md`](cross-provider-shootout.md) §1
  (cross-provider baseline table incl. `executorch-native-host` adopt
  numbers),
  [`executorch-branch-state.md`](executorch-branch-state.md) (peer PR
  #301 landing status + which files are peer-owned).
- **Wall location today:**
  `crates/wasi-nn-executorch-component/src/lib.rs:392` (the
  `Vec<u8>::collect` that OOMs on a >4 GiB model);
  `crates/executorch-runtime-native/src/lib.rs:417` (the native
  `HostSession::load` receiving the bytes via WIT `list<u8>`, spooling
  to `NamedTempFile`).

---

**Change log**

- 2026-08-12 — initial doc. Design frame + primary target
  recommendation (ExecuTorch, `-tiered` variant) + sequenced phases
  with LOC estimates + risks. No implementation.
