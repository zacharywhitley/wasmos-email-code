# Milestone 17 — `wasi:nn` ↔ `host:onnx-runtime` mapping (17.3)

Sibling to
[`milestone-16-api-mapping.md`](milestone-16-api-mapping.md). Records
the wire mapping between the wasi:nn interfaces cognition's
`crates/wasi-nn-ort-component/` EXPORTS and the
`host:onnx-runtime/runtime@0.1.0` interface it IMPORTS. Same shape as
the M16 mapping doc, deliberately simpler at every joint — ORT is
runtime-graph-load-shaped natively and its Layer-1 primitive
(`host:onnx-runtime`) was drafted against the same portable-runtime
shape as `host:tvm-runtime`, so most translations are 1:1.

**Producer-side note.** As of M17 authoring time, the upstream
`~/git/onnxruntime-wasm/` component ships as driver-shape
(`wasi:cli/run@0.2.0` export only), not with a
`host:onnx-runtime/runtime@0.1.0` export. Per plan §5.1 the branches
are: **(a)** ORT-wasm exports wasi:nn directly; **(b)** ORT-wasm
exports ORT-native session API. Cognition-side has chosen **branch
(c)** — reuse the existing `host:onnx-runtime` WIT already vendored
in cognition since an earlier design pass. Producer-side ORT-wasm
implements the export as a follow-up (proposed matching interface is
this same `host:onnx-runtime/runtime@0.1.0`, which fits ORT's session
model 1:1). This document describes the cognition-side adapter's
shape; the compose seam at 17.7 will connect once ORT-wasm ships the
export.

Cross-links:
- Plan: [`milestone-17-plan.md`](milestone-17-plan.md).
- M16 mapping table: [`milestone-16-api-mapping.md`](milestone-16-api-mapping.md).
- wasi:nn spec: [`WebAssembly/wasi-nn@71320d9`](https://github.com/WebAssembly/wasi-nn/tree/71320d95b8c6d43f9af7f44e18b1839db85d89b4)
  — same pin as M16.
- `host:onnx-runtime` vendor: [`wit-packages/host-onnx-runtime/`](../wit-packages/host-onnx-runtime/).
- Producer-side plan: [`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md).

---

## 1. World-level shape

Cognition's adapter world:

```
world wasi-nn-ort-component {
    import host:onnx-runtime/runtime@0.1.0;
    export wasi:nn/tensor@0.2.0-rc-2024-10-28;
    export wasi:nn/graph@0.2.0-rc-2024-10-28;
    export wasi:nn/inference@0.2.0-rc-2024-10-28;
    export wasi:nn/errors@0.2.0-rc-2024-10-28;
}
```

Direct sibling of M16's `world wasi-nn-tvm-component` — same four
wasi:nn exports; one Layer-1 primitive import. `wac plug` at compose
time resolves the `host:onnx-runtime/runtime@0.1.0` import onto the
upstream ORT-wasm component (once its producer-side WIT export ships).

---

## 2. Encoding-arm decision (§4 of the M16 doc; simpler here)

Where M16 had to repurpose the spec-lawful `autodetect` arm because
TVM is compile-first and no wasi:nn encoding arm names TVM's `.tar`
shape, M17 satisfies the spec-native `onnx` arm directly. Two arms
are accepted; every other arm returns `unsupported-operation`.

| wasi:nn `graph-encoding` | wasi-nn-ort behavior |
| --- | --- |
| `onnx` | Raw ONNX bytes. Passed straight to `host:onnx-runtime.session::load`. |
| `autodetect` | First-byte peek. `0x08` (protobuf varint tag `(1 << 3) | 0` for the `ir_version` field in `ModelProto`) → dispatch to `onnx` path. Anything else → `invalid-encoding`. |
| `tensorflow` | `unsupported-operation` — ORT can consume some via converters, but cognition does not ship the conversion pipeline. |
| `pytorch` | `unsupported-operation` — same story. |
| `openvino` | `unsupported-operation`. |
| `tensorflowlite` | `unsupported-operation`. |
| `ggml` | `unsupported-operation`. |

**Backend-neutral consumer note.** A consumer that wants to be
backend-agnostic writes `graph::load(bytes, autodetect, gpu)` — both
satisfiers implement `autodetect` (M16 as bundle-envelope/ustar
first-byte peek, M17 as ONNX-protobuf first-byte peek). Consumers
that hard-code `onnx` opt into ORT; consumers that hard-code
cognition's TVM bundle envelope opt into TVM.

---

## 3. Type-level mapping (§3 of the M16 doc)

### 3a. Tensor value shape

wasi:nn's `tensor` is a resource with three accessors — `dimensions`,
`ty`, `data`. The adapter holds all three verbatim as
`AdapterTensor { dims, ty, data }` on the exported side. At compute
time each `named-tensor.tensor` is converted to
`host:onnx-runtime.tensor { shape, data }` where `data` is a
typed variant (see §3b).

**Byte-count invariant** at both boundaries:
`tensor.data.len() == product(tensor.dimensions) * sizeof(tensor.ty)`.

### 3b. Dtype mapping

wasi:nn's `tensor-type` enum is closed; `host:onnx-runtime.tensor-data`
is a closed variant. The table below is exhaustive.

| wasi:nn `tensor-type` | wire size | `ort::TensorData` variant | Coercion? |
| --- | --- | --- | --- |
| `FP16` | 2 B | `float16(list<u16>)` | none (LE decode) |
| `FP32` | 4 B | `float32(list<f32>)` | none (LE decode) |
| `FP64` | 8 B | — no arm — | `invalid-argument` on input |
| `BF16` | 2 B | — no arm — | `invalid-argument` on input |
| `U8` | 1 B | `uint8(list<u8>)` | none (byte copy) |
| `I32` | 4 B | `int32(list<s32>)` | none (LE decode) |
| `I64` | 8 B | `int64(list<s64>)` | none (LE decode) |

**Compared to M16**: no I32↔U32 coercion (ORT doesn't have a U32
arm in its host WIT; if a graph needs u32 tokens the graph model
itself must declare them as int32 or int64), no VITS-encoder-shape
special case. The mapping is genuinely 1:1 for every arm that both
sides declare. FP64 / BF16 are rejected fast because
`host:onnx-runtime.tensor-data` doesn't declare them — attempting to
coerce would silently narrow.

Reverse direction — `ort::TensorData` → wasi:nn `tensor-type` on
outputs — is symmetric; the only asymmetric case is `int8`, which
has no wasi:nn arm and returns `runtime-error` (defensive; cognition's
expected models emit float32 / int64 outputs).

### 3c. Named-tensor mapping

wasi:nn's `named-tensor = tuple<string, tensor>` (in the `inference`
interface — the compute I/O type). `host:onnx-runtime` uses a nominal
record: `named-tensor { name: string, value: tensor }`. Adapter
translates by field access.

### 3d. Execution-target mapping

| wasi:nn `execution-target` | Behavior |
| --- | --- |
| `cpu` | Accepted; ORT-wasm's browser-webgpu EP falls back to CPU for ops without a WebGPU kernel. No explicit hint is passed to ORT at load time — the composed ORT-wasm variant picks its EP list. |
| `gpu` | Accepted; same treatment. The composed variant is the browser-webgpu EP build. |
| `tpu` | `unsupported-operation` — cognition has no TPU pipeline. |

The `target` is bound to the `AdapterGraph` at load time (per
wasi:nn's implicit rule — no hot-swap on a live graph). No
consumer-visible behavior gate today; the field is retained for
future variant-specific dispatch.

### 3e. Error-variant mapping

`host:onnx-runtime.runtime-error` and `host:tvm-runtime.runtime-error`
share the same shape (both drafted against the same portable-runtime
design). The wasi:nn `error-code` mapping is identical to M16's:

| `ort::RuntimeError` | wasi:nn `error-code` |
| --- | --- |
| `invalid-model(string)` | `invalid-encoding` |
| `invalid-input(string)` | `invalid-argument` |
| `execution-failed(string)` | `runtime-error` |
| `unsupported(string)` | `unsupported-operation` |
| `internal-error(string)` | `unknown` |

The Rust-side helper `ort_err_to_adapter(context, e)` prefixes the
context string ("session::load", "session::run", …) onto the ORT
message so failure sites are self-locating in the wasi:nn `error.data()`
string.

Adapter-originated errors (fast-rejects before touching ORT):

| Rust helper | wasi:nn `error-code` | Trigger |
| --- | --- | --- |
| `AdapterError::invalid_argument` | `invalid-argument` | multi-element `graph-builder`, dtype mismatch, byte-length mismatch, input-count mismatch |
| `AdapterError::invalid_encoding` | `invalid-encoding` | `autodetect` first-byte peek doesn't match ONNX |
| `AdapterError::unsupported_operation` | `unsupported-operation` | non-`onnx`/non-`autodetect` encoding, `execution-target::tpu`, FP64/BF16 input dtype |
| `AdapterError::not_found` | `not-found` | `load-by-name` (never implemented) |
| `AdapterError::runtime_error` | `runtime-error` | int8 output arm (no wasi:nn slot) |

---

## 4. Encoding-arm dispatch (§4 of the M16 doc)

Compact vs M16's long dispatch tree: two arms, one first-byte peek.

```
graph::load(builder, encoding, target)
  ├── multi-element builder → invalid-argument
  ├── target == tpu        → unsupported-operation
  ├── encoding = onnx      → session::load(builder[0]) → AdapterGraph
  ├── encoding = autodetect
  │      ├── builder[0][0] == 0x08 → session::load(builder[0]) → AdapterGraph
  │      └── else                   → invalid-encoding
  └── any other encoding   → unsupported-operation
```

No JSON envelope, no `.tar` fallback, no preopen filesystem touch,
no `graph-io.json` sidecar, no `runtime-input-schema.json` override,
no canonical load-order enforcement, no `SESSION_CACHE`.

The full M16.4 write-up covers *why* the TVM path needs all of that
scaffolding: TVM's compile-first shape + the runtime component's
load-order-dependent system-lib prefix routing. None of that structure
applies to ORT — it hands you a self-contained session per model.
The M16 → M17 diff is the single sharpest datapoint that
`host:onnx-runtime` is *not* leaking TVM implementation details into
the shared wasi:nn seam: each backend's warts stay downstream of the
wasi:nn boundary.

---

## 5. `init-execution-context` mapping

`graph.init-execution-context()` clones the `Rc<GraphInner>` into a
new `AdapterExecContext { graph }`. Cheap — no allocation beyond the
`Rc` bump; no ORT call. Multi-context coexistence is fine (each
context holds its own `Rc`, all pointing at the shared session; ORT
sessions are re-runnable).

Compared to M16 this is byte-identical.

---

## 6. `compute` mapping (§6 of the M16 doc; simpler here)

wasi:nn: `compute(inputs: list<named-tensor>) -> result<list<named-tensor>, error>`.
ORT: `session.run(inputs: list<named-tensor>) -> result<list<named-tensor>, runtime-error>`.

### 6a. Input marshaling

1. Read `graph.session.input_names()` for the expected input count.
   ORT tracks input names natively — no sidecar parsing. If
   `inputs.len() != expected`, return `invalid-argument`.
2. For each `(name, wasi_tensor_res)` in `inputs`:
   * `wasi_tensor_res.into_inner::<AdapterTensor>()` consumes the
     owned wasi:nn resource.
   * `build_ort_input(name, wasi_tensor)`:
     - byte-length check against `product(dims) * sizeof(ty)`;
     - dtype coercion table (§3b) — FP64/BF16 fast-reject.
   * Push into the `ort::NamedTensor` list.

The order of `inputs` is not significant on the wire (per
`host:onnx-runtime` doc: "Order in either list is not significant" —
ORT's session does its own name-based lookup). The adapter preserves
caller order for simplicity; missing / duplicate / mis-named entries
surface as ORT-side `invalid-input` and map to wasi:nn
`invalid-argument` via `ort_err_to_adapter`.

### 6b. `session::run` invocation

`graph.session.run(&ort_inputs)` — sync-in-WIT + async-in-WebGPU
translation transparent; the JSPI suspension lives inside the
ORT-wasm runtime's `browser:webgpu` boundary the M15 stack
established. Same shape as M16.

### 6c. Output marshaling

ORT returns `list<named-tensor>` with names populated from the
graph's declared output names. For each `(pos, NamedTensor { name,
value })`:

* `build_wasi_output(pos, name, value)`:
  - dtype reverse mapping (§3b);
  - `int8` output has no wasi:nn arm → `runtime-error`.
* Wrap the resulting `AdapterTensor` in a wasi:nn `tensor` resource
  and push `(name, tensor_res)` into the output list.

No positional fallback needed (ORT always returns names). No sidecar
parsing. No U32 downcast. The path is significantly shorter than
M16's — most of that shortness comes from ORT tracking metadata
natively that TVM does not.

---

## 7. Diffs vs M16 at a glance

| Concern | M16 (TVM) | M17 (ORT) |
| --- | --- | --- |
| Encoding arm | `autodetect` (repurposed) + JSON bundle envelope | `onnx` (native) + `autodetect` (fast-path) |
| Filesystem preopen | Required (`INFLECT_MODEL_DIR` / `/models`) | Not touched |
| Sidecars | `graph-io.json` + optional `runtime-input-schema.json` | None (ORT tracks names natively) |
| Session cache | Per-preopen-root canonical-load-order cache (§5.6 in M16 lib.rs) | None (ORT sessions are self-contained) |
| Load-order enforcement | Encoder-first-then-decoder eager warmup | None |
| dtype coercion table | I32↔U32 (VITS tokens), I32↔I64, I64↔I32, I64↔U32 | 1:1 for all wasi:nn arms that ORT declares |
| FP64/BF16 policy | Fast-reject (TVM tars never emit them) | Fast-reject (no ORT arm) |
| I8 policy | Runtime-error on output (defensive) | Runtime-error on output (defensive) |
| Load-by-name | `not-found` | `not-found` |
| Line count in `src/lib.rs` | 1216 | ~530 |

Both crates ship the same wasi:nn export surface bit-for-bit; the
diff above is entirely below the wasi:nn seam. **This is the
cross-backend-portability proof at the mapping level.**

---

## 8. Producer-side status (17.1 branch (c))

Producer-side export landed at ORT-wasm commits
[`c456fe2`](https://github.com/tegmentum/onnxruntime-wasm/commit/c456fe2)
(vendor `host:onnx-runtime@0.1.0` WIT) +
[`bc2a964`](https://github.com/tegmentum/onnxruntime-wasm/commit/bc2a964)
(export `host:onnx-runtime/runtime@0.1.0` alongside `wasi:cli/run`).
The composed artifact
`build-wasi-sdk/link/onnxruntime-wasi.component.wasm` now exports
both, matching branch **(c)** in the plan `§5.1` enumeration.

### 8.1 Cognition-side compose loop closed

`bash scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu`
now succeeds end-to-end (previously exited at the ORT-wasm export
guardrail). The composed artifact
`target/wasm32-wasip1/release/inflect.composed.wasi-nn-ort-webgpu.wasm`
exports `wasi:nn/*` at its outermost boundary and internally routes
the adapter's `host:onnx-runtime` import onto the producer's export.

A native-compose variant
`bash scripts/compose-runtime.sh --provider=wasi-nn-ort-mobilenet-smoke`
plugs cognition's `crates/wasi-nn-ort-mobilenet-smoke/` consumer onto
the wasi-nn-ort provider stack (no wasi-rs shim, no wasmcm-transpile)
producing `inflect.native.wasi-nn-ort-mobilenet.wasm` — a
`wasi:cli/command`-shaped artifact runnable directly under
`browser-webgpu-host`.

### 8.2 Fix landed: producer-side wit-bindgen-c return-polarity bug

**Status:** ✅ fixed in `onnxruntime-wasm@46c8ff8`
(`fix(driver): invert Guest impl return polarity for wit-bindgen-c convention`).
Cognition-side E2E smoke closes at `ARGMAX=470`,
`ARGMAX_VALUE=15205.501`, `INFERENCE_MS≈298` after rebuilding
`onnxruntime-wasi.component.wasm` and re-composing the
`inflect.native.wasi-nn-ort-mobilenet` artifact against the fixed
producer.

The historical diagnosis below is retained for the record — the
polarity convention it documents remains load-bearing for any
future guest impl added to `host_onnx_runtime_impl.cc`.

---

The E2E smoke fails at `graph::load` with
`ErrorCode::InvalidEncoding: session::load: ort invalid-model:`
(empty payload). Root cause is on the producer side, in
`~/git/onnxruntime-wasm/src/driver/host_onnx_runtime_impl.cc`.

**Convention.** wit-bindgen-c's generated wrapper reads
`bool result` from the guest impl as
`ret.is_err = !returnValue` (see the request_adapter import at
`build-wasi-sdk/wit-bindgen/onnxruntime_webgpu.c` line ~2839 for the
same convention on imports). So the guest impl **must return `true`
on success** (populate the `*ok_out` param) and **`false` on error**
(populate the `*err_out` param).

**Producer bug.** All the guest impl functions for `session::load` /
`session::run` in `host_onnx_runtime_impl.cc` invert this: they
`return true` after calling `SetInvalidModel` / `SetInternalError`
(error paths), and `return false` after populating the ok handle
(success path). The wrapper reads this inverted signaling and:

- On real success (returned `false`) → wrapper says "err", reads
  from the uninitialized `runtime_error_t err` stack local. The
  uninitialized struct usually reads back as `tag=0` (invalid_model)
  with an empty `.val.invalid_model` string — exactly what
  cognition's adapter surfaces as
  `ErrorCode::InvalidEncoding: ...: ort invalid-model:` (empty).
- On real error (returned `true`) → wrapper says "ok", reads from
  the uninitialized `own_session_t ok` stack local. The garbage
  handle would then trap on the next method call.

**Fix.** Invert the return value on every path in
`host_onnx_runtime_impl.cc`'s `exports_host_onnx_runtime_runtime_*`
functions:

- `return true;` after `SetError()` → `return false;`
- `return false;  // is_err = false` at the success path →
  `return true;  // is_err = false`
- Sanity-check the same convention applies to `method_session_run`
  and any other guest impl with a `bool` return.

This is a producer-side one-line-per-function change. Cognition's
adapter needs no changes.

### 8.3 Verified via the M18 CLI driver

The `wasi:cli/run` driver path (`driver_main.cc`) does not go through
wit-bindgen-c's `bool` return; it invokes ORT via the internal C++ API
and calls `printf` / `exit()` directly. That path continues to work
(`bash ~/git/onnxruntime-wasm/scripts/bench-mobilenetv2-m18.sh`
produces `argmax=470`). The bug is specific to the
`host:onnx-runtime/runtime@0.1.0` export shape — which is the seam
cognition's `wasi-nn-ort-mobilenet-smoke` exercises for the first time
end-to-end.

### 8.4 Alternative (branch (a))

Independent of the above bug fix: the ORT-wasm project could export
`wasi:nn` directly and cognition's adapter crate would collapse to a
compose-time badge — one WIT import, one WIT export, no code. That
would be strictly better for adopter ergonomics but takes more
producer-side effort (ORT-wasm has to grow the full wasi:nn resource
shape); option (c) — the path this milestone lands — is the cheaper
producer-side hop.
