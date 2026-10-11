# `host:onnx-runtime` — Native-capability interface plan

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: design the `host:onnx-runtime` WIT interface deferred out of
Milestone 7. Distinct from the numbered-milestone plans in shape —
this is a targeted interface design, not a work programme — but same
discipline: opinionated defaults, alternatives called out, unknowns
surfaced as open questions.

Reads on top of
[`milestone-7-completion.md`](milestone-7-completion.md) §3 (the
`ort`-cannot-build-for-wasm finding),
[`milestone-7-plan.md`](milestone-7-plan.md) §3.6 (the current
inference seam), and `wit/inference.wit` (the interface the wasm-side
provider needs to keep exporting). References to WasmOS files use
absolute paths under `/Users/zacharywhitley/git/wasmos/`.

---

## 1. Problem

Milestone 7.2 discovered that the `ort` Rust crate cannot compile for
`wasm32-wasip1`: `ort` links against Microsoft's ONNX Runtime, which
is C++ and has no wasm target
([`milestone-7-completion.md`](milestone-7-completion.md) §3). Two
consequences reshaped M7:

1. **`crates/inference-provider-ort/src/lib.rs`** (M7.2, commit
   `88a27ba`) shipped a wasm-side `invoke` stub that always returns
   `inference-error::execution-failed`. The wasm component is a valid
   manifest carrier and satisfies the `tegmentum:ai/inference` WIT
   contract shape, but it cannot actually execute a graph.
2. **`crates/inflect-component-wasmos-host/src/host/mod.rs`** (M7.5,
   commit `a1d353e`) satisfies `tegmentum:ai/inference` natively via
   `inflect-ort-kernel::invoke`. The composition the embedder actually
   loads is the **partial** plug (`inflect.partial.wasm`) with
   inference left as an unresolved import. The full plug
   (`inflect.composed.wasm`) exists as a demo of composition
   mechanics but wedges immediately on `invoke`.

The completion doc §7 called out the WasmOS-idiomatic answer:

> **`host:onnx-runtime` native interface.** The WasmOS-idiomatic
> answer for making `inference-provider-ort` actually functional.
> Would let the full composition work at runtime (currently the
> composed inference provider throws execution-failed). Significant
> new WIT design.

That is this plan.

---

## 2. Goals and non-goals

### Goals

1. **Make `inference-provider-ort` actually work as a wasm component.**
   Its `invoke` stops returning `execution-failed` for real calls.
2. **Make the full `wac plug` composition runnable.** After this
   lands, `inflect.composed.wasm` synthesizes audio end-to-end when
   loaded by an embedder that supplies `host:onnx-runtime`.
3. **Preserve the M7.5 embedder as a still-viable path.** Callers
   that want the M7.5 shape (native inference bypassing the extra
   WIT hop) keep it. The interface is ADD, not REPLACE — same
   relationship WasmOS's `adapter-wasmtime` has to `wasmos-runtime`
   per ADR-0004 §Layer-3.
4. **Follow ADR-0004's Layer-1 pattern.** `host:onnx-runtime` is a
   minimal per-host native primitive at the OS/C++ edge. Session
   caching, model-bundle assembly, config-blob storage, error
   normalization all live above it in the wasm provider.

### Non-goals

- Redesigning `tegmentum:ai/inference`. The M5 interface is the
  caller-facing contract and stays unchanged.
- Zero-copy tensor passthrough. Value-based `list<T>` tensors
  already pay two copies; this pays one more. Same pattern as
  `wit/inference.wit` §3.1 future work; still deferred.
- Multi-runtime abstraction. TVM would get its own `host:tvm-runtime`
  per the one-primitive-per-capability-edge rule (§4.1.1).
- wasi-nn convergence. Flagged as a deferred spike (§9).
- Embedder work beyond wiring the interface into the M7.5 embedder.
  A pure-`wasmos-runtime` integration stays the deferred follow-up
  from `milestone-7-completion.md` §7.

---

## 3. What to steal from WasmOS's `host:wasmtime`

WasmOS's reference for a `host:*` native-capability WIT is the
`host:wasmtime@0.10.0` package at
`/Users/zacharywhitley/git/wasmos/wit/*.wit` (25+ files, one interface
each: `store.wit`, `engine.wit`, `instance.wit`, `component.wit`,
`module.wit`, `types.wit`, `trap.wit`, ...). Its consumer is
`adapter-wasmtime` at
`/Users/zacharywhitley/git/wasmos/crates/adapter-wasmtime/`, which
imports `host:wasmtime/*` and exports the portable `wasmos:runtime/*`
per its `wit/world.wit`. Manifest declares
`"provides": ["wasmos:runtime/core", ...]`,
`"requires": ["wasm:mvp", "wasmos:host/http"]`.

Patterns to copy:

- **Resource-heavy shape.** `store.wit`'s `resource store`,
  `instance.wit`'s `resource instance` — WIT resources model stateful
  native handles across the seam. `host:onnx-runtime` mirrors this
  with `resource session`.
- **Single-package, multi-file WIT layout** (all files declare
  `package host:wasmtime@0.10.0;`, cross-file `use` imports).
- **Coarse `error` record.** `wit/types.wit:44` `record error {
  message, trap-code?, wasm-backtrace? }`. Pattern: one error type
  per capability, message string always, structured addenda when they
  exist. Applied here as a five-case `runtime-error` variant.
- **`priority` + `enhanced-by` manifest fields.** Same shape as our
  existing three provider manifests.
- **Layer split per ADR-0004**
  (`/Users/zacharywhitley/git/wasmos/docs/adr/0004-portable-adapter-owns-capability-semantics.md`):
  capability semantics live in wasm, native code only at the OS/C++
  edge. `host:onnx-runtime` sits exactly where that ADR wants a
  Layer-1 primitive.

Patterns explicitly NOT copied:

- **Two-package versioning** (`0.10.0` LTS at `wit/`, `0.11.0` delta
  at `wit-latest/`). A single `@0.1.0` is enough; §8 flags versioning.
- **25+ interfaces.** ORT's C API is narrower than wasmtime's; one
  `runtime` interface with one resource covers Inflect.

---

## 4. Interface design

### 4.1 Load-bearing decisions

Four calls shape the interface. Each is a real fork with alternatives.

#### 4.1.1 One host primitive per runtime, not one per accelerator

**Chosen:** `host:onnx-runtime`, ORT-specific.

Alternative: `host:tensor-runtime` covering ORT today and
TVM/OpenVINO/wasi-nn tomorrow. Rejected because ORT's model — named
sessions, named tensors, `run(inputs) -> outputs` — differs from
TVM's compiled-module + positional-input model and from wasi-nn's
opaque graph; any common abstraction becomes a lowest-common
denominator that recovers none of the benefit. ADR-0004's Layer-1
rule is "one primitive per capability edge, uniformly shaped across
hosts of the SAME runtime" — not one primitive spanning every
runtime. A future TVM provider gets `host:tvm-runtime`;
`tegmentum:ai/inference` stays the portable facade.

#### 4.1.2 Session is a WIT resource, not an opaque handle

**Chosen:** `resource session` with static loader, per-instance
methods, drop semantics.

Alternative: `session-handle: u64`. Simpler for hand-rolled FFI;
loses WIT-native lifetime tracking (automatic drop, borrow-vs-own).
Every `host:*` interface in WasmOS that stands up stateful native
handles uses resources (`store`, `instance`, `wasm-memory`, `module`,
`component`). Cargo-component and `wasmtime::component::bindgen!`
handle resource-typed host imports today (M7.5 proves it for
`tegmentum:ai/inference/model`).

#### 4.1.3 Model bytes cross the WIT boundary, no filesystem hint

**Chosen:** `session::load(model-bytes: list<u8>)`. Wasm provider
reads off WASI preopen (or, eventually, `host:artifact-fetch@0.1.0`)
and passes to host.

Alternative: `load-from-path(path: string)`. Faster (one fewer
copy); tighter access control. Rejected because it couples the
interface to a filesystem-shaped world — ADR-0004 wants Layer-1
primitives uniform across hosts, and a browser-hosted or
non-filesystem host has no path to read from. Bytes-in decouples
from artifact delivery. §8 flags the path variant as an optimization.

#### 4.1.4 Sessions self-contained, no global "runtime" resource

**Chosen:** no `resource runtime`. Each session independent.

Alternative (matches wasmtime's model): a `runtime` resource owning
global config (execution providers, thread pools, log level), with
`session::load(runtime, bytes)`. Rejected because (a)
`ort::Session::builder().commit_from_memory(bytes)` already gives
each session its own env lazily, and shared-thread-pool tuning is
out of scope for v0.1.0, and (b) it doubles the resource types for
gain we don't currently need. Options records on `session::load`
absorb any future tuning without pulling in a global-runtime
resource.

### 4.2 Sketched WIT

Matches the pattern set by `wit/inference.wit` (Milestone 5) and by
`/Users/zacharywhitley/git/wasmos/wit/store.wit` /
`instance.wit` (host:wasmtime). Single package, single interface,
one resource.

```wit
package host:onnx-runtime@0.1.0;

/// The native ONNX Runtime capability. Wasm providers that need to
/// execute ONNX graphs import this interface; the host implements it
/// against a linked ONNX Runtime C++ library (via the Rust `ort`
/// crate on wasmtime-based hosts). Shaped after ORT's own C API
/// (named sessions, named tensors, run(inputs) -> outputs), not after
/// any portable abstraction — see docs/host-onnx-runtime-plan.md §4.1.1
/// for why.
///
/// Positioning: this is the ADR-0004 Layer-1 primitive
/// (/Users/zacharywhitley/git/wasmos/docs/adr/0004-...md). Callers do
/// not use it directly for portability — they call the portable
/// `tegmentum:ai/inference` interface, which is provided by a wasm
/// component (`inference-provider-ort`) that owns model-bundle
/// assembly, session cache, and error mapping. This interface is the
/// C++-edge primitive that provider imports.
interface runtime {
    /// Element-type + payload for one tensor. Byte-identical layout to
    /// `tegmentum:ai/inference.tensor-data`; provider translates by
    /// copy (or eventually by rename-only if we introduce a WIT
    /// `use` across the two packages — see §8).
    variant tensor-data {
        float32(list<f32>),
        float16(list<u16>),
        int32(list<s32>),
        int64(list<s64>),
        uint8(list<u8>),
        int8(list<s8>),
    }

    /// A tensor: shape + typed payload. Shape is batch-major
    /// little-endian, matching ONNX and NumPy convention.
    record tensor {
        shape: list<u32>,
        data: tensor-data,
    }

    /// A named input or output for `run`.
    record named-tensor {
        name: string,
        value: tensor,
    }

    /// Failure modes from `session::load` and `session::run`. Five
    /// cases, same shape as `tegmentum:ai/inference.inference-error`;
    /// the provider maps between them 1:1.
    variant runtime-error {
        /// Model bytes could not be parsed as an ONNX graph, or the
        /// host's ONNX Runtime rejected them.
        invalid-model(string),
        /// An input tensor was structurally wrong (unknown name,
        /// shape mismatch, dtype mismatch, missing required input).
        invalid-input(string),
        /// The graph parsed and ran but the runtime raised an error
        /// during execution.
        execution-failed(string),
        /// The host doesn't support something asked for (e.g. an
        /// element type this interface declares but the host's ORT
        /// build wasn't compiled with).
        unsupported(string),
    }

    /// A loaded ONNX session. Owned by the host. Guest holds a
    /// handle; dropping it releases the host-side ORT session.
    ///
    /// Design note: one session = one graph, matching ORT's C API.
    /// The wasm provider that composes multiple graphs into a
    /// "model bundle" (e.g. encoder + decoder in Inflect) holds
    /// multiple `session` resources — one per .onnx file.
    resource session {
        /// Load an ONNX graph from its raw bytes. Blocking; may take
        /// seconds for large models. Returns a session ready for
        /// `run`.
        ///
        /// Deliberately not `constructor(bytes)` because constructors
        /// cannot return `result<...>` in WIT; a static function
        /// preserves the failure shape.
        load: static func(model-bytes: list<u8>) -> result<session, runtime-error>;

        /// Names of the inputs the loaded graph declares. Order
        /// matches the ONNX graph's declared input order.
        input-names: func() -> list<string>;

        /// Names of the outputs the loaded graph declares.
        output-names: func() -> list<string>;

        /// Run the session with the given named inputs. Order in
        /// either list is not significant; outputs are returned in
        /// the graph's declared output order.
        run: func(inputs: list<named-tensor>) -> result<list<named-tensor>, runtime-error>;
    }
}
```

That is the entire interface. One WIT file, one interface, one
resource, four functions, three records, two variants, one error
type. Compare to `host:wasmtime@0.10.0`'s 25+ files: ORT's C API is
narrower than wasmtime's, and the interface reflects that.

### 4.3 What lives above this in the wasm provider

Everything the current `LoadedModel` and `SessionCache` do in
`crates/inflect-ort-kernel/src/onnx.rs` moves into the wasm provider
(`crates/inference-provider-ort/`), because it's all pure Rust and
can run in wasm:

- Model-name whitelisting (`"inflect-nano" | "inflect-micro"`).
- Bundle assembly (`encoder.onnx` + `decoder.onnx` + `config.json`)
  — provider reads three files, calls `session::load` twice, stores
  config bytes on `ModelRes`.
- Session cache keyed by model name: `HashMap<String, (session,
  session)>`.
- `model.metadata("config.json")` serving cached bytes.
- Error mapping: `runtime-error::invalid-model` →
  `inference-error::model-not-found`, etc. 1:1.
- WASI-preopen file reads for M7 mode, replaced by
  `host:artifact-fetch@0.1.0` when hosts provide it.

The `inflect-ort-kernel` crate becomes native-embedder-only. Wasm
provider stops depending on it.

---

## 5. Sub-task breakdown

Five sub-tasks + completion doc. One commit per sub-task, one PR
total.

### 5.1 — Add the WIT

- New file: `wit/deps/host-onnx-runtime/runtime.wit`, verbatim §4.2.
  Path mirrors WasmOS's `wit/deps/host-*` convention.
- No changes to `wit/inference.wit` or `wit/speech.wit`; M5 contract
  is untouched.

### 5.2 — Rewire `crates/inference-provider-ort/`

- Delete the wasm-side stub `invoke` body (`src/lib.rs:205-226`).
- Add `import host:onnx-runtime/runtime;` to `world inference-provider`
  in `wit/world.wit`.
- Wasm provider now: reads model bytes off WASI preopen (unchanged);
  calls `runtime::session::load(bytes)` for each of `encoder.onnx`
  and `decoder.onnx`; stores the two session handles alongside
  `config.json` bytes on `ModelRes`; routes `invoke("encoder",
  inputs)` to `encoder_session.run(inputs)` via one-shot tensor copy
  translation.
- Provider becomes a real working provider — no more
  `execution-failed` stub.

### 5.3 — Implement the interface on the M7.5 embedder

- New file `crates/inflect-component-wasmos-host/src/host/onnx_runtime.rs`.
  Implements the wasmtime host trait for `host:onnx-runtime/runtime`,
  backed by `inflect-ort-kernel::LoadedModel` calls (adapted to take
  bytes rather than a directory) plus `session.run(inputs)`.
- Sessions live in the wasmtime resource table; drop evicts.
- Same `bindgen!` + `add_to_linker` pattern as the existing
  `tegmentum:ai/inference` wiring at
  `crates/inflect-component-wasmos-host/src/host/mod.rs:263-268`.
- Keep the existing `tegmentum:ai/inference` host impl in place;
  which one is used is selected by which composition the embedder
  loads (§6).

### 5.4 — Switch composition to full-plug, prove it runs

- `scripts/compose.sh` already emits both `inflect.composed.wasm`
  (full) and `inflect.partial.wasm` (phonemizer-only). After 5.2 the
  full composition can run — flip the M7.5 embedder default to
  `inflect.composed.wasm`, verify bit-exact MD5 match against
  `65c75c8498be18675f140118953cb406`.
- Embedder's `bindgen!` world switches from `inflect-partial` to
  `inflect`. Inference leaves the embedder's imports;
  `host:onnx-runtime` appears in its place.

### 5.5 — Tests + `inspect` output

- Update `crates/inflect-component-wasmos-host/src/inspect.rs`
  natives-first resolution so `tegmentum:ai/inference` resolves via
  composed `inference-provider-ort`, and `host:onnx-runtime` is what
  the embedder reports as its native-provided capability.
- Update `tests/e2e.rs` to load the full composition and assert
  bit-exact match.
- Existing tests (32 lib + 3 host + 1 M5 e2e) unchanged.
- New: unit test on `inference-provider-ort`'s WIT surface driven by
  a mock `host:onnx-runtime` (const outputs); catches the copy
  translation in isolation.

### 5.6 — Completion doc

- `docs/host-onnx-runtime-completion.md`, same shape as the
  milestone-N-completion docs.
- Update `docs/milestone-7-completion.md` §7 to link the completion
  and remove `host:onnx-runtime` from the deferred list.

---

## 6. Migration story — the three embedders

| Embedder | Provides `tegmentum:ai/inference`? | Provides `host:onnx-runtime`? | Loads which composition? |
| --- | --- | --- | --- |
| `crates/inflect-component-host/` (M5) | Yes, natively. | No. | Uncomposed `inflect.component.wasm`. |
| `crates/inflect-component-wasmos-host/` (M7.5, post-plan) | Yes (still). | Yes (added). | Both, selectable. |

**Recommendation:** keep the M5 host as-is. It's the
vanilla-wasmtime regression control
(`milestone-7-completion.md` §6); its reason for existing is to run
the Inflect component **without** any WasmOS plumbing. Adding a
`host:onnx-runtime` impl there is pure scope creep — the M5 host
is the "does it still work without WasmOS at all" path.

The M7.5 embedder grows both linker paths and selects between the
full and partial plugs via `--composed`. Full plug (default) uses
`host:onnx-runtime`; partial plug uses `tegmentum:ai/inference`
natively — kept viable for callers that don't want the extra WIT
hop (perf-sensitive, maximum control over tensor translation).

Alternative considered: delete the partial-plug path entirely once
the full plug works. Rejected — the partial plug is strictly simpler
(no extra copies, no WIT-boundary sessions) and belongs alongside
the full plug as an opt-in perf choice, exactly the ADR-0004
§Layer-3 pattern.

---

## 7. Testing strategy

Three tiers, extending M7's:

1. **Existing unchanged.** M5's 32 lib + 3 host + 1 e2e; M7's wasmos
   e2e (currently pins the partial-plug path); the M5 vanilla path
   stays green as regression control.
2. **New wasm-provider unit test.** `crates/inference-provider-ort/tests/`
   drives a mock `host:onnx-runtime` implementation via
   `wasmtime::component::bindgen!` from native Rust, exercises `invoke`
   with canned tensors, asserts the copy translation is byte-identical.
3. **New wasmos-embedder e2e.** Adds a variant to the existing e2e
   that loads `inflect.composed.wasm` and asserts bit-exact MD5.
   Runs alongside the partial-plug variant.

Golden vectors (RNG bit-exact, normalize_text cases) live in the
shared Inflect crate and don't need re-testing at this layer.

---

## 8. Decisions (all four questions answered)

Four calls needed before implementation. All four went with the
plan's recommendation:

1. **Interface name: `host:onnx-runtime@0.1.0`.** Mirrors WasmOS's
   own `host:wasmtime`; consistent with backend-specific native
   primitives. Future `host:tvm-runtime` gets the same prefix.
2. **Tensor types: re-declare in `host:onnx-runtime`, not `use`.**
   Package is self-contained; preserves ADR-0001 layering (Layer-1
   primitive doesn't depend on Layer-2 capability types). Copy
   translation is small vs. inference itself.
3. **Path-based `session::load`: defer.** Ship `load(bytes)` alone
   for v0.1.0. Add `load-from-path(path: string)` in a later minor
   version only if profiling shows the copy hurts (models are
   15–40 MB one-shot at startup, so likely fine).
4. **Provider manifest optional requires: both `wasi:filesystem?`
   and `host:artifact-fetch?`.** Provider tries `host:artifact-fetch`
   first, falls back to WASI preopen. Keeps the door open for a real
   WasmOS artifact service without breaking today's disk-based flow.

---

## 9. Risks

- **`ort` version drift.** Same M4 §12 concern, still real. M5 host,
  M7.5 embedder, and any `host:onnx-runtime` impl all link the same
  `ort` crate today via `inflect-ort-kernel`; if they diverge, the
  composed graph's numeric output may drift. The WIT boundary catches
  neither dtype-support-matrix differences nor numerical-precision
  differences between ORT versions. Mitigation: the shared kernel
  gates this by construction, and the M7 bit-exact-match e2e would
  flag drift immediately.
- **Wasmtime resource-typed host imports for a fresh interface.**
  M7.5 proved `tegmentum:ai/inference/model` works as a wasmtime-hosted
  resource. The specific pattern here — guest gets a `session` from a
  static loader, calls methods, drops — hasn't been exercised. Prototype
  the smallest possible case (mock session, `input-names` returns a
  constant) before writing the full provider translation.
- **Cross-resource lifetime coupling.** The provider's `ModelRes`
  holds `session` handles. Two resource-typed host interfaces share
  the same wasmtime table; wasmtime supports it, but if the model
  drops before its sessions the release order matters. Test explicitly.
- **Should session lifecycle be a WIT resource at all?** §4.1.2
  chose yes on tooling-precedent grounds. If the cross-resource issue
  above turns out real, revisit with `session-id: u64` +
  `session::close(id)` as an escape hatch.
- **Model bytes as `list<u8>`.** Encoder + decoder can be 40+ MB;
  every load copies through the WIT canonical ABI. Once-per-model
  keeps it off the hot path but the allocation spike at startup is
  real. Same trade-off wasmtime accepts for module bytes. Acceptable.
- **wasi-nn convergence spike (deferred).** WASI's `wasi:nn` also
  models "load a graph, feed it tensors, get outputs" — but with an
  opaque graph, positional I/O, and a broader-audience shape
  (multiple accelerators). Whether to adopt/extend it instead is a
  real question. Recommend deferring: the `host:wasmtime` precedent
  argues for a native-runtime-specific primitive, and `wasi:nn`'s
  design differs enough that adopting it would reshape
  `inference-provider-ort` more than this plan wants.

---

## 10. Summary of decisions

| # | Decision | Choice |
| --- | --- | --- |
| §4.1.1 | Interface scope | `host:onnx-runtime`, ORT-specific. TVM gets its own primitive later. |
| §4.1.2 | Session representation | WIT `resource session`, not opaque handle. |
| §4.1.3 | Model bytes delivery | Guest passes bytes to `session::load`. No path variant in v0.1.0. |
| §4.1.4 | Global runtime resource | None. Each session self-contained. |
| §4.2 | Interface size | One package, one interface, one resource, four functions. |
| §6 | M5 embedder migration | No change. Stays as vanilla-wasmtime regression control. |
| §6 | M7.5 embedder migration | Switches to full-plug by default. Partial-plug remains selectable. |
| §8 | Open questions | Four surfaced; recommended answers noted. |

Everything else — record layouts, error-variant shape, subtask
ordering, testing tiers — is a call the plan makes without
pre-decision.
