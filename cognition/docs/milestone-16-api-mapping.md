# Milestone 16 — `wasi:nn` → `host:tvm-runtime` API mapping

**Purpose.** Mechanical reference for [Milestone 16](milestone-16-plan.md)
sub-tasks 16.3-16.6 (crate scaffold, `graph::load` adapter,
`graph-execution-context::compute` adapter, error/tensor marshaling
helpers). Every wasi:nn resource, method, record, variant, enum, flag,
and top-level function is enumerated below with its cognition-side
counterpart so 16.3-16.6 can be executed without re-deriving the diff.

**Source (implementing).** `wit-packages/wasi-nn/wit/wasi-nn.wit` —
`package wasi:nn@0.2.0-rc-2024-10-28` — 160 lines, 3 resources, 4
interfaces (`tensor`, `graph`, `inference`, `errors`), 1 example world
(`ml`). Vendored M16.1 from
[`WebAssembly/wasi-nn@71320d9`](https://github.com/WebAssembly/wasi-nn/tree/71320d95b8c6d43f9af7f44e18b1839db85d89b4).

**Target (satisfied by).**
`crates/tvm-runtime-component/src/lib.rs` — imports
`host:tvm-runtime/runtime@0.1.0`; exposes `session::load(bytes)` +
`session.run(list<tensor>) -> list<tensor>`. Descriptor of design in
`wit-packages/host-tvm-runtime/wit/tvm-runtime.wit`. Helper crate for
metadata parsing + dtype coercion:
`crates/inference-provider-tvm/src/lib.rs` (used as reference, not
depended on — see plan doc §4 row 16.2 and 5.6.a "new crate,
host:tvm-runtime direct" decision).

**Scope.** M16 satisfier. This doc maps wasi:nn *onto* cognition's
existing surface — implementing it, not extending upstream. Encoding
arms other than `autodetect` return `unsupported-operation` (§3). Load
by name returns `not-found` (§1c). Multi-`graph-builder` lists return
`invalid-argument` (§5). Cognition-authored decisions surfaced in the
M16 plan doc §5 are frozen here as the design contract 16.3-16.6
execute against.

**How to read the tables.**
- The wasi:nn column names the entity in the vendored spec.
- The cognition-side column names its counterpart in the M16 satisfier
  crate (`crates/wasi-nn-tvm-component/`), the imported
  `host:tvm-runtime/runtime@0.1.0` interface, or a helper module.
- The action column is one of: **1:1** (direct pass-through), **map**
  (translate values), **coerce** (dtype conversion), **synthesize**
  (satisfier owns the concept; nothing upstream), **reject** (return
  a wasi:nn error-code), or **inherit** (cross-boundary transparency
  handled below the satisfier — e.g. WebGPU-JSPI async).

---

## 1. wasi:nn interface enumeration (spec side)

The four interfaces + one world declared in the vendored file. Every
resource, method, record, variant, enum, and function is listed
authoritatively so the satisfier's exports match byte-for-byte.

### 1a. `interface tensor`

| Kind | Name | Signature / definition |
| --- | --- | --- |
| type alias | `tensor-dimensions` | `list<u32>` |
| enum | `tensor-type` | 7 arms: `FP16, FP32, FP64, BF16, U8, I32, I64` |
| type alias | `tensor-data` | `list<u8>` (row-major byte payload; length = product(dims) × sizeof(ty)) |
| resource | `tensor` | Owned; three methods + constructor |
| constructor | `tensor.constructor` | `(dimensions: tensor-dimensions, ty: tensor-type, data: tensor-data)` |
| method | `tensor.dimensions` | `() -> tensor-dimensions` |
| method | `tensor.ty` | `() -> tensor-type` |
| method | `tensor.data` | `() -> tensor-data` |

**Exports required from satisfier:** 1 resource + 3 methods + 1
constructor + 1 `[resource-drop]tensor` slot.

### 1b. `interface graph`

| Kind | Name | Signature / definition |
| --- | --- | --- |
| use | `errors.{error}` | Imported from sibling interface. |
| use | `tensor.{tensor}` | Imported from sibling interface. |
| use | `inference.{graph-execution-context}` | Imported from sibling interface. |
| resource | `graph` | Owned; single method (below) |
| method | `graph.init-execution-context` | `() -> result<graph-execution-context, error>` |
| enum | `graph-encoding` | 7 arms: `openvino, onnx, tensorflow, pytorch, tensorflowlite, ggml, autodetect` |
| enum | `execution-target` | 3 arms: `cpu, gpu, tpu` |
| type alias | `graph-builder` | `list<u8>` (one opaque buffer; a `list<graph-builder>` groups them for backends that split IR + weights) |
| function | `load` | `(builder: list<graph-builder>, encoding: graph-encoding, target: execution-target) -> result<graph, error>` |
| function | `load-by-name` | `(name: string) -> result<graph, error>` (implementation-specific naming; opaque to the spec) |

**Exports required from satisfier:** 1 resource + 1 method + 2
top-level functions + 1 `[resource-drop]graph` slot. Note: the two
top-level functions (`load`, `load-by-name`) belong to the interface,
not to the `graph` resource.

### 1c. `interface inference`

| Kind | Name | Signature / definition |
| --- | --- | --- |
| use | `errors.{error}` | Imported from sibling interface. |
| use | `tensor.{tensor}` | Imported from sibling interface. |
| type alias | `named-tensor` | `tuple<string, tensor>` |
| resource | `graph-execution-context` | Owned; single method (below) |
| method | `graph-execution-context.compute` | `(inputs: list<named-tensor>) -> result<list<named-tensor>, error>` |

**Exports required from satisfier:** 1 resource + 1 method + 1
`[resource-drop]graph-execution-context` slot. **Note the single-call
shape** — no separate `set-input` / `get-output` in the current spec
(this differs from wasi-nn's earlier witx era and from some older
non-authoritative documentation; the plan doc §4 row 16.5 already
called this out).

### 1d. `interface errors`

| Kind | Name | Signature / definition |
| --- | --- | --- |
| enum | `error-code` | 9 arms: `invalid-argument, invalid-encoding, timeout, runtime-error, unsupported-operation, too-large, not-found, security, unknown` |
| resource | `error` | Owned; two methods (below) |
| method | `error.code` | `() -> error-code` |
| method | `error.data` | `() -> string` (backend-specific status message) |

**Exports required from satisfier:** 1 resource + 2 methods + 1
`[resource-drop]error` slot.

### 1e. `world ml`

```
world ml {
    import tensor;
    import graph;
    import inference;
    import errors;
}
```

**Cognition-side mirror world** (declared in
`crates/wasi-nn-tvm-component/wit/world.wit` at 16.3):

```
package tegmentum:wasi-nn-tvm;

world satisfier {
    import host:tvm-runtime/runtime@0.1.0;
    export wasi:nn/tensor@0.2.0-rc-2024-10-28;
    export wasi:nn/graph@0.2.0-rc-2024-10-28;
    export wasi:nn/inference@0.2.0-rc-2024-10-28;
    export wasi:nn/errors@0.2.0-rc-2024-10-28;
}
```

Flipping `import` → `export` on the four wasi:nn interfaces is the
satisfier's whole reason for being. The single import
(`host:tvm-runtime/runtime@0.1.0`) is what `wac plug` resolves at
composition time onto the M15 tvm-runtime-component (per plan doc §4
row 16.7).

### 1f. Method count summary

- **wasi:nn exports** to implement: 3 resources + constructor + 5
  methods + 2 top-level functions = **11 code paths** + **4
  `[resource-drop]` slots**.
- **`host:tvm-runtime` imports** consumed: `session::load` (static
  function) + `session::run` + `[resource-drop]session` = 3 code paths.
- **Adapter fanout**: 1 wasi:nn `load` call → 1 `session::load` call
  (single-graph autodetect envelope; multi-graph is a caller pattern
  where each graph is one `wasi:nn/graph.load(...)` call). See §6.

---

## 2. Cognition-side counterparts

Each wasi:nn method mapped to its `host:tvm-runtime` counterpart or
adapter body. `-` = no direct counterpart; adapter is authoritative.

### 2a. Constructor / accessor methods on `tensor`

| wasi:nn method | Cognition-side | Action |
| --- | --- | --- |
| `tensor.constructor(dimensions, ty, data)` | Store `(dimensions, ty, data)` in an adapter-owned struct `AdapterTensor { dims: Vec<u32>, ty: TensorType, data: Vec<u8> }`. | synthesize |
| `tensor.dimensions()` | Return `self.dims.clone()`. | 1:1 |
| `tensor.ty()` | Return `self.ty`. | 1:1 |
| `tensor.data()` | Return `self.data.clone()`. | 1:1 |
| `[resource-drop]tensor` | Rust Drop implicit. | 1:1 |

Note: `wasi:nn/tensor` is *value-shaped* — dimensions/ty/data are
plain fields, not references to a runtime tensor. Cognition's
adapter never touches `host:tvm-runtime` at tensor construction; the
translation to `host:tvm-runtime.tensor { shape, data }` happens
inside `graph-execution-context.compute` (see §6).

### 2b. `graph` methods + top-level functions

| wasi:nn entity | Cognition-side | Action |
| --- | --- | --- |
| `graph` resource | Adapter-owned struct `AdapterGraph { session: tvm::Session, graph_io: GraphIo, target: ExecutionTarget }` — one `host:tvm-runtime` session per loaded graph. | synthesize |
| `graph.init-execution-context()` | Return an `AdapterExecContext { graph: Rc<AdapterGraph> }` resource. **No `host:tvm-runtime` call** — TVM's Relax VM has no notion of a "context"; each `session.run` is independent. The context resource exists solely to satisfy wasi:nn's shape. | synthesize |
| `load(builder, encoding, target)` | Encoding-dispatch (§4) → autodetect the envelope → resolve bundle bytes → call `session::load(bytes)` on the imported `host:tvm-runtime`. See 16.4 checklist (§7) for step ordering. | map |
| `load-by-name(name)` | Return `error-code::not-found` with a message pointing at `load(...)` + the envelope schema. M16 does not implement a named registry; §7.5 of the plan doc reserves this for a future cognition-side cache design if needed. | reject |
| `[resource-drop]graph` | Rust Drop → releases `AdapterGraph` → Drops the `tvm::Session` handle → satisfier's imported `[resource-drop]session` fires against the M15 tvm-runtime-component. | inherit |

### 2c. `graph-execution-context` methods

| wasi:nn entity | Cognition-side | Action |
| --- | --- | --- |
| `graph-execution-context` resource | Adapter-owned struct `AdapterExecContext { graph: Rc<AdapterGraph> }`. Frame-level state (input/output buffers) is transient — allocated per `compute()` call, dropped after return. | synthesize |
| `graph-execution-context.compute(inputs)` | (a) resolve each `named-tensor`'s string name to a positional index via `graph.graph_io.inputs[*].name`; (b) marshal each wasi:nn `tensor` (dims + ty + data) → `host:tvm-runtime.tensor { shape, data: TensorData::* }` per §3 with dtype coercion; (c) call `graph.session.run(positional_tensors)`; (d) marshal outputs back to `named-tensor` using `graph.graph_io.outputs[i]` for names; (e) return `list<named-tensor>`. Full mechanism in §6. | map |
| `[resource-drop]graph-execution-context` | Rust Drop implicit — no host-side release; the context is satisfier-local. | 1:1 |

### 2d. `error` methods

| wasi:nn entity | Cognition-side | Action |
| --- | --- | --- |
| `error` resource | Adapter-owned struct `AdapterError { code: ErrorCode, data: String }`. Constructed by helpers in the adapter's `errors.rs` module from `tvm::RuntimeError` values, envelope-parse failures, dtype-coercion refusals, and other adapter-level rejections. | synthesize |
| `error.code()` | Return `self.code`. | 1:1 |
| `error.data()` | Return `self.data.clone()`. | 1:1 |
| `[resource-drop]error` | Rust Drop implicit. | 1:1 |

---

## 3. Type marshaling

### 3a. `wasi:nn/tensor.tensor` → `host:tvm-runtime.tensor`

| wasi:nn field | `host:tvm-runtime` field | Action |
| --- | --- | --- |
| `dimensions: list<u32>` | `shape: list<u32>` | 1:1 (identical shape + element type; direct copy) |
| `ty: tensor-type` (enum) | *dissolved* — carried in the `tensor-data` variant discriminator | see 3b |
| `data: list<u8>` (raw byte payload) | `data: tensor-data` (typed variant of `list<T>`) | reinterpret bytes as typed elements per `ty`; see 3b |

**Byte-count invariant.** wasi:nn's `tensor-data = list<u8>` is
row-major and its length must equal `product(dimensions) × sizeof(ty)`.
The adapter reinterprets those bytes as the typed element list carried
by `host:tvm-runtime.tensor-data`. On the output path the inverse
copy: `host:tvm-runtime.tensor-data` variant discriminator picks the
wasi:nn `tensor-type`; the typed element list is serialized back to
`list<u8>` in row-major order.

### 3b. `wasi:nn/tensor.tensor-type` → `host:tvm-runtime.tensor-data` variant

| wasi:nn `tensor-type` arm | `host:tvm-runtime.tensor-data` variant arm | Action |
| --- | --- | --- |
| `FP16` | `float16(list<u16>)` | 1:1 (both are raw 16-bit payload; DLPack `code=2 bits=16`) |
| `FP32` | `float32(list<f32>)` | 1:1 |
| `FP64` | *no counterpart* | **reject** — return `error-code::invalid-argument` on input; return `error-code::unsupported-operation` if a session ever emits it on output (cognition's TVM tars never do). |
| `BF16` | *no counterpart* | **reject** — same as `FP64` above; cognition's stack has no BF16 today. |
| `U8` | `uint8(list<u8>)` | 1:1 |
| `I32` | `int32(list<s32>)` | 1:1 (default; see below for the U32-coercion case) |
| `I64` | `int64(list<s64>)` | 1:1 |

**No wasi:nn arm exists for `U32`.** This is the M14.6d gap the plan
doc §4 row 16.2.iii called out. Cognition's post-M14.6d full-WebGPU
encoder tar declares `tokens: uint32` (DLPack `code=1 bits=32`);
`host:tvm-runtime.tensor-data` accordingly has a `uint32(list<u32>)`
variant. Consumers of wasi:nn can only pass `I32` for that slot.

**Coercion rule (transparent, on the input path):** if the loaded
graph's per-input dtype metadata (from `graph-io.json` +
`runtime-input-schema.json` per the pattern in
`crates/inference-provider-tvm/src/lib.rs`) declares `uint32` for a
positional input, and the wasi:nn caller passes `I32` bytes for that
input, the adapter reinterprets each 4-byte lane as `u32` after a
bounds check `x >= 0` (i.e. the high bit must be clear — VITS token
IDs are always small positive integers per the fixture that lands
byte-identical MD5 in M14/M15). Fails with `error-code::invalid-argument`
+ a message identifying the offending element position if any lane's
high bit is set.

**Mirror rule (on the output path):** if the graph emits `uint32`,
the adapter downcasts to `I32` iff no lane sets the high bit, else
raises `error-code::runtime-error` (an unexpected wide value should
never occur; VITS is int32-safe by construction). Cognition's current
graphs do not emit `uint32` outputs, so this path is defensive.

**Rejection rule (fast):** wasi:nn `FP64` and `BF16` on the input path
error immediately at compute-time with `error-code::invalid-argument`,
message `"tensor-type FP64/BF16 not supported by wasi:nn-tvm satisfier
(cognition's TVM tars never emit these dtypes)"`. No coercion is
attempted; a silent widen/narrow would violate the byte-transparency
gate the M16 satisfier ships against (plan doc §2 row 9).

### 3c. `wasi:nn/graph.graph-encoding` → cognition's bundle-format decision

Per plan doc §5.1 Option C — repurpose `autodetect`. Any other arm is
rejected fast; the M17-candidate ORT satisfier will honor `onnx`
directly (plan doc §7.1).

| wasi:nn `graph-encoding` arm | Cognition-side | Action |
| --- | --- | --- |
| `openvino` | *no path* | **reject** with `error-code::unsupported-operation`, data `"OpenVINO encoding not supported; cognition's TVM stack is compile-first — see docs/milestone-16-plan.md §1"`. |
| `onnx` | *no path* in M16 | **reject** with `error-code::unsupported-operation`, data `"ONNX encoding not supported by wasi-nn-tvm satisfier; M17 candidate wasi-nn-ort satisfier is the intended path — see docs/milestone-16-plan.md §7.1"`. |
| `tensorflow` | *no path* | **reject** with `error-code::unsupported-operation`, data mirrors OpenVINO. |
| `pytorch` | *no path* | **reject** — same shape. |
| `tensorflowlite` | *no path* | **reject** — same shape. |
| `ggml` | *no path* | **reject** — same shape. |
| `autodetect` | Peek the first `graph-builder` bytes → dispatch to §4 loader. | map |

### 3d. `wasi:nn/graph.execution-target` → cognition's variant

Per plan doc §5.5.c — per-variant satisfier. The M16 satisfier ships
in three build variants matching M15's set: `wasi-nn-tvm-component`
(base CPU), `wasi-nn-tvm-component-webgpu` (hybrid), and
`wasi-nn-tvm-component-webgpu-full` (full-GPU). The compile-time
variant determines which underlying tvm-runtime-component gets plugged
in under `wac plug` (per plan doc §4 row 16.7).

| wasi:nn `execution-target` arm | Cognition-side | Action |
| --- | --- | --- |
| `cpu` | Base tvm-runtime-component variant. In the hybrid/full satisfier variant, still routes to the base variant if the graph's compile-info declares CPU-only. | map |
| `gpu` | Whichever WebGPU variant the composed satisfier was built against — hybrid decodes on WebGPU (CPU encoder), full-GPU runs both on WebGPU. Consumer picks the shape by composition choice, not by wasi:nn call. | map |
| `tpu` | *no path* | **reject** with `error-code::unsupported-operation`, data `"execution-target::tpu not supported; cognition has no TPU pipeline"`. |

**Semantic note (per plan doc §5.13).** wasi:nn binds
`execution-target` at `load` time, not at `compute` time. A consumer
who wants to switch targets on the same graph must reload. Aligns with
cognition's per-variant composition model — no runtime device
rebinding is required or supported.

### 3e. `wasi:nn/errors.error-code` ← cognition's failure modes

Rows are keyed by cognition's failure source; each source maps to
exactly one wasi:nn `error-code` arm. The `error.data()` string is
constructed to identify both the failure class and the offending
input/graph so consumers can diagnose without cross-referencing the
adapter source.

| Cognition-side failure | wasi:nn `error-code` | `error.data()` shape |
| --- | --- | --- |
| Envelope JSON parse failure (§4) | `invalid-encoding` | `"envelope parse: <serde_json error>"` |
| Envelope schema mismatch (§4 — no recognized `tvm-bundle-ref` / `tvm-bundle-inline` key) | `invalid-encoding` | `"envelope: expected 'tvm-bundle-ref' or 'tvm-bundle-inline' key"` |
| Envelope references a `.tar` not present under the WASI preopen | `not-found` | `"tar '<path>' not found under preopen (INFLECT_MODEL_DIR=<...>)"` |
| Encoding arm ≠ `autodetect` (§3c) | `unsupported-operation` | Per-arm message from §3c. |
| `execution-target::tpu` (§3d) | `unsupported-operation` | Per §3d. |
| `list<graph-builder>` length ≠ 1 (§5) | `invalid-argument` | `"wasi-nn-tvm satisfier accepts single-element graph-builder list; got <N>"` |
| First `graph-builder` neither JSON nor tar (§4) | `invalid-encoding` | `"autodetect: first bytes match neither JSON object (0x7B) nor POSIX ustar (offset 257 magic)"` |
| wasi:nn `FP64` / `BF16` on input (§3b) | `invalid-argument` | Per §3b. |
| wasi:nn `I32` → declared `uint32` element bounds fail (§3b) | `invalid-argument` | Per §3b (points at element position + input name). |
| wasi:nn tensor byte-length mismatches `product(dims) × sizeof(ty)` | `invalid-argument` | `"tensor '<name>': data length <N> != product(dims) * sizeof(ty) = <M>"` |
| wasi:nn tensor input name not present in graph metadata | `invalid-argument` | `"input '<name>' not declared in graph-io.json inputs (known: [...])"` |
| `tvm::RuntimeError::InvalidModel(msg)` | `invalid-encoding` | `"tvm invalid-model: <msg>"` (the module bytes couldn't be parsed as a Relax-VM .so; encoding-level failure at the runtime layer) |
| `tvm::RuntimeError::InvalidInput(msg)` | `invalid-argument` | `"tvm invalid-input: <msg>"` (shape/dtype mismatch caught by `vm.builtin.check_tensor_info`) |
| `tvm::RuntimeError::ExecutionFailed(msg)` | `runtime-error` | `"tvm execution-failed: <msg>"` |
| `tvm::RuntimeError::Unsupported(msg)` | `unsupported-operation` | `"tvm unsupported: <msg>"` (typically means the composed variant doesn't ship the required kernel set — CPU-only variant asked to run a WebGPU tar) |
| `tvm::RuntimeError::InternalError(msg)` | `unknown` | `"tvm internal-error: <msg>"` (temp-file I/O, allocation, unexpected host state) |
| Adapter panics or catches-unwind | `unknown` | `"wasi-nn-tvm satisfier internal: panic — <payload>"` |

**Arms not currently produced by the M16 satisfier:** `timeout` (no
timeouts in the sync-call path — wasi:nn `compute` returns when TVM
returns), `too-large` (no size limits enforced at the satisfier; if
tvm-runtime-component or WebGPU refuses a too-large buffer that
surfaces as `runtime-error` from below), `security` (no privileged
operations gated at the satisfier — WASI preopen enforcement lives in
the host).

---

## 4. Encoding autodetect logic (§5.1 Option C, formalized)

The plan doc §5.1 landed on Option C: repurpose the `autodetect`
encoding arm. The single-file wasi:nn spec explicitly names
`autodetect` semantics as "the runtime picks how to interpret
builders." Cognition's satisfier's decision — "this is a TVM bundle
envelope" — is spec-lawful under that clause.

### 4a. Byte-header dispatch

Given `builder: list<graph-builder>` with `len(builder) == 1` (§5) and
`bytes = builder[0]`, the adapter dispatches:

```
peek(bytes) →
    (a) bytes.starts_with(b"{"):                             → JSON envelope
    (b) bytes.len() >= 265 && &bytes[257..262] == b"ustar":   → raw tar
    (c) otherwise:                                           → error-code::invalid-encoding
```

Formally:
- **JSON envelope path.** Parse `bytes` as UTF-8, then as a JSON
  object via `serde_json::from_slice::<serde_json::Value>(&bytes)`.
  Dispatch on the top-level key (§4b).
- **Raw tar path.** Treat `bytes` as the compiled `.tar` (encoder-only
  or decoder-only bundle in the M14/M15 shape) and hand directly to
  `host:tvm-runtime/runtime.session::load(bytes)`. No sidecar
  metadata is available in this shape, so the adapter synthesizes a
  minimal `GraphIo { inputs: [], outputs: [] }` — the wasi:nn caller
  MUST pass tensors by positional-index-shaped name (`"input_0"`,
  `"input_1"`, ...) since the adapter has no name↔position table.
  This branch is provided as a plumbing convenience; production
  callers should use the JSON envelope (4b) which carries the graph
  metadata reference.
- **Neither JSON nor tar magic.** Return
  `error-code::invalid-encoding`, data per §3e.

**Byte offsets confirmed against the POSIX ustar spec:** the `ustar`
magic string sits at byte offset 257 (32-byte header field starting
with `"ustar"` for POSIX; older non-POSIX tar variants lack the magic
and are rejected — cognition's `tvm_compile.py` always emits POSIX
ustar via Python's `tarfile.PAX_FORMAT`).

**Fast path.** Peek the first byte only: `bytes[0] == b'{'` covers the
JSON case in one comparison. Only fall through to the tar-magic check
if the first byte is not `{`.

### 4b. JSON envelope schema — v1

Consumers of the JSON envelope pass a single-element `graph-builder`
whose bytes are UTF-8 JSON of one of two shapes. Version 1 ships the
first; the second is reserved additively per plan doc §5.8.

**v1 (shipped):**

```json
{
  "tvm-bundle-ref": {
    "tar-path": "encoder.tar",
    "graph-name": "encoder"
  }
}
```

- `tar-path` — relative path under the WASI preopen the satisfier
  reads model bytes from. Preopen mount point defaults to `/models`;
  overridable via `INFLECT_MODEL_DIR` (matches the M7 preopen contract
  `inference-provider-tvm` already uses; adapter re-uses the same
  environment lookup for symmetry).
- `graph-name` — key into the co-located `graph-io.json` sidecar. The
  adapter parses `graph-io.json` from the same preopen and selects the
  entry matching `graph-name` to populate `AdapterGraph.graph_io`.
  Bundle-shape autodetect for `graph-io.json` mirrors
  `inference-provider-tvm/src/lib.rs` — same parser (`serde_json`),
  same schema (`{ "<graph>": { "inputs": [...], "outputs": [...] } }`).
- `runtime-input-schema.json` (optional adjacent sidecar) — same
  best-effort parse as `inference-provider-tvm`; if present, its
  per-input dtype overrides `graph-io.json`'s. This is what enables
  the `I32 → uint32` coercion for VITS tokens on the M14.6d
  full-WebGPU encoder.

**v1-additive (reserved for §5.8 in-memory contingency, NOT shipped in
M16):**

```json
{
  "tvm-bundle-inline": {
    "tar-bytes": "<base64-encoded .tar payload>",
    "graph-io": { "<graph>": { "inputs": [...], "outputs": [...] } },
    "runtime-input-schema": { "<graph>": { "<input>": "<dtype>" } }
  }
}
```

Bundle bytes and all metadata carried inline; no preopen touch. The
adapter's `load(...)` path splits on the top-level key first
(`tvm-bundle-ref` vs `tvm-bundle-inline`); adding v1-additive later
does not break v1 consumers.

**Unrecognized top-level key** → `error-code::invalid-encoding` with
data per §3e.

### 4c. Envelope size expectation

v1 envelopes are ~80-120 bytes UTF-8 (tar-path + graph-name + object
scaffolding). v1-additive envelopes carrying inline bundle bytes are
model-size (~4-40 MB depending on variant). The adapter treats
envelope size as a diagnostic only — no upper bound is enforced; the
host's WASI-side memory limit is authoritative.

---

## 5. `list<graph-builder>` handling

wasi:nn's `load(builder: list<graph-builder>, ...)` accepts a *list*
of builders because backends like OpenVINO need IR + weights passed as
two separate byte arrays. Cognition's bundle shape does not use this
pattern.

**M16 contract:** exactly one element. Zero or two-plus elements
return `error-code::invalid-argument` with data per §3e.

**Rationale.** cognition's JSON envelope (4b) carries a single logical
bundle reference. A multi-element list would encode either (a) two
independent bundles (encoder + decoder as two `load(...)` calls is the
correct shape — one wasi:nn `graph` per compiled `.so`) or (b) IR +
weights split (not a shape cognition's TVM stack produces). Both are
handled outside the multi-element `graph-builder` mechanism.

**Future extension.** If a downstream consumer surfaces a legitimate
use case for the multi-element pattern (e.g. TVM parameters detached
from the compiled shared library), the envelope schema (4b) can grow
a `tvm-bundle-parts` variant that carries positional part semantics —
that would be a v2 additive change layered atop v1.

---

## 6. `compute(list<named-tensor>) -> list<named-tensor>` mapping

The primary inference call. Every step from wasi:nn tensors on the
guest boundary down to `host:tvm-runtime.session.run(...)` and back.

### 6a. Input-marshalling sequence

Given `inputs: list<named-tensor>` on the wasi:nn boundary and the
loaded `AdapterGraph { session, graph_io, target }`:

1. **Length check.** `inputs.len() == graph_io.inputs.len()` — if
   not, return `error-code::invalid-argument` (data: `"expected N
   inputs, got M"`).
2. **Name → position resolution.** Build a positional `Vec<Tensor>`
   of length `graph_io.inputs.len()`. For each `(name, wasi_tensor)`
   in `inputs`:
   - Look up `graph_io.inputs.iter().position(|i| i.name == name)`.
   - If missing → return `error-code::invalid-argument` (data:
     `"input '<name>' not declared in graph metadata"`).
   - If already filled → return `error-code::invalid-argument`
     (data: `"input '<name>' provided twice"`).
3. **Byte-length invariant.** For each wasi_tensor,
   `wasi_tensor.data.len() == product(wasi_tensor.dimensions) *
   sizeof(wasi_tensor.ty)`. Reject with `error-code::invalid-argument`
   otherwise (per §3e).
4. **Dtype coercion.** For each positional slot, if
   `graph_io.inputs[pos].dtype.is_some()` and the wasi:nn `ty`
   doesn't match, apply the coercion table (§3b). The M14 hot path
   is wasi:nn `I32` → declared `uint32` for VITS tokens with a
   per-element `x >= 0` bounds check.
5. **Byte reinterpret.** Convert wasi:nn `data: list<u8>` into the
   typed `host:tvm-runtime.tensor-data` variant using `bytemuck::cast_slice`
   or `chunks_exact(...)` per the target element type. Endianness is
   little-endian per DLPack + WIT conventions on the wasm targets
   cognition ships.
6. **Shape.** Copy `wasi_tensor.dimensions` (`list<u32>`) directly
   into `host:tvm-runtime.tensor.shape` (`list<u32>`).

### 6b. `session.run` invocation

`positional_tensors: Vec<tvm::Tensor>` handed to
`self.graph.session.run(positional_tensors)`. This is the JSPI-async
call boundary — when the composed satisfier variant is
`wasi-nn-tvm-webgpu` or `wasi-nn-tvm-webgpu-full`, the WebGPU
dispatch inside tvm-runtime-component suspends via JSPI transparently
to the wasi:nn contract's sync WIT shape (plan doc §5.3). The
satisfier does no async translation of its own.

Failures from `session.run` — `tvm::RuntimeError::*` — map via §3e.

### 6c. Output-marshalling sequence

`outputs: Vec<tvm::Tensor>` returned from `session.run`. Adapter:

1. **Length check.** `outputs.len() == graph_io.outputs.len()` — if
   not, return `error-code::runtime-error` (this shouldn't happen;
   would indicate a metadata-vs-runtime mismatch below the adapter).
2. **Byte serialize.** For each `tvm::Tensor`, serialize
   `tensor.data` (the typed variant) back to `list<u8>` little-endian
   using the inverse of step 5 above.
3. **Reject unsupported output dtypes.** If a session ever emits
   `float64` or `bfloat16` variants (cognition's current graphs do
   not), the adapter has no wasi:nn `tensor-type` to name them —
   return `error-code::runtime-error` (data:
   `"tvm output '<name>' has dtype <tag> unrepresentable in wasi:nn/tensor.tensor-type"`).
4. **U32 downcast.** If the tvm output variant is `uint32`, per §3b
   downcast to wasi:nn `I32` after a `x <= i32::MAX` per-lane check.
   Fails with `error-code::runtime-error` on overflow.
5. **Construct `named-tensor` list.** For each `(pos, tvm_tensor)`:
   emit `(graph_io.outputs[pos].clone(), wasi_tensor_from_tvm(tvm_tensor))`.
6. **Return** `Ok(named_tensors)`.

### 6d. Multi-context coexistence

Multiple `graph-execution-context` resources against the same `graph`
share the underlying `tvm::Session` (via `Rc`). Since the frame-level
state (input/output buffers) is transient per `compute()` call, N
concurrent contexts against one graph do not interfere at the wasi:nn
boundary — TVM's Relax VM is invoked sequentially per session (there
is no in-flight parallelism on a single `tvm::Session`; concurrent
`compute()` calls on the same graph serialize below the adapter). If
a future wasi:nn contract exposes explicit parallelism on
`graph-execution-context`, that would surface a new coexistence edge
addressed by an M16b-style follow-up.

**Multi-graph coexistence** — the M14.7 fork fix (per-load `_lib`
proxy, canonicalized as `a6e4d3a`) covers N concurrent `session::load`
calls under one composed runtime. N wasi:nn `load(...)` calls fanning
out to N `session::load` calls inherit that fix transparently.

---

## 7. Sub-task checklists (16.3 → 16.6)

Distilled from §1-§6. Every bullet is one atomic edit; ordering within
a checklist is dependency-safe (later edits assume earlier ones
landed).

### 7a. 16.3 — Scaffold `crates/wasi-nn-tvm-component/`

Files to create + inline notes on their shape. Mirrors the physical
layout of `crates/inference-provider-tvm/`. LoC in this task is small
(~200 lines including boilerplate); the meat lands in 16.4-16.6.

1. `crates/wasi-nn-tvm-component/Cargo.toml` — package name
   `wasi-nn-tvm-component`. `[lib] crate-type = ["cdylib"]`.
   `[package.metadata.component]` block per cargo-component convention.
   Dependencies: `wit-bindgen` (matches the version other providers
   pin), `serde` + `serde_json` (envelope + graph-io parsing).
   No `tokio` / `async-trait` — the wasi:nn contract is sync.
2. `crates/wasi-nn-tvm-component/wit/world.wit` — the mirror world
   declaration from §1e. `package tegmentum:wasi-nn-tvm; world satisfier { ... }`.
3. `crates/wasi-nn-tvm-component/wit/deps/wasi-nn/` — symlink to
   `../../../../wit/deps/wasi-nn/` OR
   `../../../../wit-packages/wasi-nn/wit/` (match the sibling providers'
   convention; per `inference-provider-tvm` the second form is used).
4. `crates/wasi-nn-tvm-component/wit/deps/host-tvm-runtime/` — symlink
   to the same target as `inference-provider-tvm/wit/deps/host-tvm-runtime/`.
5. `crates/wasi-nn-tvm-component/build.rs` — either delegates to
   cargo-component or is absent per sibling-provider pattern. Match
   `inference-provider-tvm/build.rs` verbatim.
6. `crates/wasi-nn-tvm-component/src/lib.rs` — skeleton with
   `wit_bindgen::generate!({ path: "wit", world: "satisfier" })`
   inside a `bindings` module. `Guest` impl for the four exported
   interfaces returning `Err(error::from_code(ErrorCode::UnsupportedOperation, "not yet implemented"))`
   at every method. Placeholder body only.
7. `crates/wasi-nn-tvm-component/provider-manifest.json` — matches
   the sibling `inference-provider-tvm/provider-manifest.json` shape:
   `{ "id": "wasi-nn-tvm", "provides": "wasi:nn/...", "requires":
   ["host:tvm-runtime@0.1.0"] }`. Referenced via `include_bytes!` in a
   `#[cfg(target_family = "wasm")] #[link_section = "wasmos-provider-manifest"]`
   static in `src/lib.rs` — matches `inference-provider-tvm/src/lib.rs`
   lines 66-70.
8. Root `Cargo.toml` — add `wasi-nn-tvm-component` to the workspace
   members list (verify current member list first — matches the M15
   pattern that added tvm-runtime-component variants).
9. **Verify:** `cargo component build -p wasi-nn-tvm-component` produces
   a wasm; `wasm-tools component wit target/wasm32-wasip1/debug/wasi_nn_tvm_component.wasm`
   reports exports of `wasi:nn/{tensor, graph, inference, errors}@0.2.0-rc-2024-10-28`
   and imports of `host:tvm-runtime/runtime@0.1.0`. Size expected <500 KB
   (skeleton) — will grow to ~1-2 MB with 16.4-16.6 body.

**Checklist item count:** 9.

### 7b. 16.4 — `graph::load` adapter body

Implement the encoding-dispatch + envelope-parse + `session::load` chain.
All code inside `src/load.rs` (or inline in `lib.rs` if <200 LoC).

1. Top-level `graph::load(builder, encoding, target)` guest impl:
   - Match on `target`: `Tpu` → `Err(unsupported-operation, ...)`;
     `Cpu` / `Gpu` → continue.
   - Match on `encoding`: only `Autodetect` continues; every other arm
     → `Err(unsupported-operation, per-arm message per §3c)`.
   - Length check on `builder`: `builder.len() == 1` per §5 or
     `Err(invalid-argument, ...)`.
   - Delegate to `dispatch_envelope(&builder[0], target)`.
2. `dispatch_envelope(bytes, target)`:
   - Peek: `bytes[0] == b'{'` → `load_json_envelope(bytes, target)`.
   - Peek: `bytes.len() >= 265 && &bytes[257..262] == b"ustar"` →
     `load_raw_tar(bytes, target)`.
   - Else → `Err(invalid-encoding, per §3e magic-bytes message)`.
3. `load_json_envelope(bytes, target)`:
   - `serde_json::from_slice::<Envelope>(bytes)` where `Envelope` is
     an untagged enum with `TvmBundleRef` and `TvmBundleInline` variants.
   - `TvmBundleInline` (v1-additive) → return
     `Err(unsupported-operation, "tvm-bundle-inline envelope shape reserved for §5.8 in-memory contingency; not shipped in M16")`.
   - `TvmBundleRef { tar_path, graph_name }`:
     - Resolve preopen root: `std::env::var("INFLECT_MODEL_DIR").unwrap_or_else(|_| "/models".into())`.
     - Read `<root>/<tar_path>` bytes; on ENOENT → `Err(not-found, per §3e)`.
     - Read `<root>/graph-io.json` best-effort; parse via
       `parse_graph_io(bytes, graph_name)` mirroring
       `inference-provider-tvm::parse_graph_io_json` (share the parser
       shape; implementation copy is OK per plan doc §5.6.a — no
       tegmentum-vocab dependency).
     - Read `<root>/runtime-input-schema.json` best-effort; on parse
       success, merge dtypes into `graph_io.inputs[*].dtype` — mirror
       `inference-provider-tvm::parse_runtime_input_schema`.
     - Call `tvm::Session::load(tar_bytes)` — the imported
       `host:tvm-runtime/runtime.session::load` static function.
       Map `tvm::RuntimeError::*` via §3e.
     - Construct `AdapterGraph { session, graph_io, target }`, wrap
       in `Rc<_>`, mint as wasi:nn `graph` resource, return.
4. `load_raw_tar(bytes, target)`:
   - Call `tvm::Session::load(bytes.to_vec())` directly.
   - Synthesize empty `GraphIo { inputs: vec![], outputs: vec![] }` —
     document that this path requires positional-name inputs at
     `compute()` time.
   - Wrap in `AdapterGraph`, mint, return.
5. `graph::load-by-name(name)`: `Err(not-found, "load-by-name not implemented by wasi-nn-tvm satisfier; use load(...) with autodetect encoding + envelope")`.
6. `graph.init-execution-context()`: return
   `Ok(AdapterExecContext { graph: self.clone() })` — no host call.
7. **Verify:** hand-invoke via a tiny test-driver consumer wasm that
   builds a v1 envelope pointing at an M15-baseline `encoder.tar`,
   asserts `graph::load` returns Ok, asserts `init-execution-context`
   returns Ok.

**Checklist item count:** 7.

### 7c. 16.5 — `graph-execution-context.compute` adapter body

Implement the input-marshal / session.run / output-marshal chain. All
code inside `src/compute.rs` (or inline). Ordering must follow §6a-c
step-by-step.

1. Top-level `graph-execution-context.compute(inputs)` guest impl —
   entry point calls into an internal `compute_inner(&self.graph, inputs)`.
2. `compute_inner(graph, inputs)`:
   - Length check `inputs.len() == graph.graph_io.inputs.len()` per §6a.1.
   - Allocate `Vec<Option<tvm::Tensor>>` of correct length.
   - For each `(name, wasi_tensor)` in `inputs`:
     - Resolve position (§6a.2).
     - Byte-length invariant (§6a.3).
     - Fetch declared dtype (`graph.graph_io.inputs[pos].dtype.as_deref()`).
     - Call `build_tvm_input(pos, &name, wasi_tensor, declared)` —
       marshals dims + does dtype coercion. Returns
       `Result<tvm::Tensor, AdapterError>`.
     - Store in the positional slot; error if slot already filled.
   - Unwrap the `Vec<Option<_>>` into `Vec<tvm::Tensor>`; any `None`
     → `Err(invalid-argument, "missing input at position <N>")`.
3. `build_tvm_input(pos, name, wasi_tensor, declared)`:
   - Compute expected byte length; verify `wasi_tensor.data.len()`
     matches per §6a.3.
   - Reject `wasi_tensor.ty` in `{FP64, BF16}` immediately (§3b).
   - Fast path: `declared` is None OR `declared` matches wasi's `ty` →
     byte-reinterpret directly via `bytemuck::cast_slice` (or
     equivalent) into the corresponding `tvm::TensorData::*` variant;
     copy dims into `tvm::Tensor.shape`; return.
   - Coercion path: `declared == Some("uint32")` && wasi's `ty == I32`:
     interpret bytes as `&[i32]`, walk with a per-lane `x >= 0` check,
     collect into `Vec<u32>`, emit `TensorData::Uint32(v)`.
   - Coercion path: `declared == Some("int32")` && wasi's `ty == I32`:
     no-op copy (byte-identical); emit `TensorData::Int32(v)`.
   - Any other declared/wasi-ty combo → `Err(invalid-argument,
     "coercion from wasi <ty> to declared <declared> not implemented for wasi-nn-tvm satisfier")`.
4. Call `graph.session.run(positional_tensors)`. Map
   `tvm::RuntimeError` per §3e.
5. `build_wasi_output(pos, tvm_tensor, output_name)`:
   - Match `tvm_tensor.data`: each variant → corresponding wasi:nn
     `TensorType` + byte-serialize the typed list via
     `bytemuck::cast_slice` (or equivalent).
   - `Uint32` output: downcast per §6c.4; error on overflow.
   - `Float64` / `BFloat16` variants (defensive): `Err(runtime-error, per §6c.3)`.
   - Return `wasi_nn::Tensor { dimensions: tvm_tensor.shape,
     ty, data: bytes }`.
6. Assemble `Vec<named_tensor>`; return.
7. **Verify:** parameterized test-driver that calls
   `graph::load` + `init-execution-context` + `compute` end-to-end
   against the M15 VITS fixture; assertion is byte-identical outputs
   vs a direct `tegmentum:ai/inference` invoke against the same
   session bytes.

**Checklist item count:** 7.

### 7d. 16.6 — Error + tensor marshaling helpers

Cross-cutting utilities reused across 16.4 + 16.5. Landing 16.4 + 16.5
first and then extracting is fine; carving out this checklist so the
patterns are enumerated. All code inside `src/errors.rs` +
`src/tensor.rs` (or inline).

1. `impl From<tvm::RuntimeError> for AdapterError` — cases per §3e's
   `tvm::RuntimeError::*` rows. Error resource construction:
   `AdapterError { code, data }` where the wasi:nn `error` resource
   wraps this struct and its `code()` + `data()` methods return the
   fields directly (per §2d).
2. `AdapterError::invalid_argument(msg)`, `AdapterError::invalid_encoding(msg)`,
   `AdapterError::unsupported_operation(msg)`, `AdapterError::not_found(msg)`,
   `AdapterError::runtime_error(msg)`, `AdapterError::unknown(msg)` —
   named constructors for each arm the satisfier produces. Not
   producing `timeout` / `too-large` / `security` (§3e note).
3. Bytes-to-typed helpers (§3b table, input direction):
   - `fn bytes_as_f32(data: &[u8]) -> Result<Vec<f32>, AdapterError>` —
     length check `data.len() % 4 == 0`; use `bytemuck::pod_collect_to_vec`
     or safe chunked iteration.
   - Same shape for `f16` (as `Vec<u16>`), `u8`, `s32`, `s64`, `u32`
     (via the coercion path — no direct wasi:nn arm for `U32`).
4. Typed-to-bytes helpers (§3b table, output direction):
   - `fn f32s_to_bytes(v: &[f32]) -> Vec<u8>` via `bytemuck::cast_slice`.
   - Same shape for the other supported dtypes.
5. Bounds-check helpers:
   - `fn i32s_to_u32s(name: &str, v: &[i32]) -> Result<Vec<u32>, AdapterError>`
     — per-lane `x >= 0` (input path, VITS-tokens coercion; §3b).
   - `fn u32s_to_i32s(name: &str, v: &[u32]) -> Result<Vec<i32>, AdapterError>`
     — per-lane `x <= i32::MAX as u32` (output-path defensive; §6c.4).
6. `fn expected_byte_len(dims: &[u32], ty: TensorType) -> usize` —
   per-`ty` element-size table times `dims.iter().product::<u64>()`.
   Used at §6a.3.
7. `fn resolve_position(inputs_meta: &[InputSpec], name: &str) -> Result<usize, AdapterError>`
   — walks `inputs_meta` for a name match; error uses §3e's "input not
   declared" message including the known-inputs list for
   diagnosability.
8. **Verify:** unit tests inside `src/tensor.rs` for each byte
   round-trip helper (`f32 → bytes → f32`, `i32 → bytes → i32`, etc.)
   confirming byte-identical output. Bounds-check helpers get their
   own tests (in-range succeeds, out-of-range returns `invalid-argument`).

**Checklist item count:** 8.

### 7e. Cumulative

- 16.3: **9** items (crate scaffold, wit deps, cargo-component build).
- 16.4: **7** items (encoding dispatch, envelope parse, session::load
  wiring).
- 16.5: **7** items (compute() end-to-end wiring).
- 16.6: **8** items (error mapping, tensor helpers, bounds checks).
- Total: **31** atomic checklist items across 16.3-16.6.

---

## 8. Cross-references

- [`docs/milestone-16-plan.md`](milestone-16-plan.md) — parent plan;
  this doc executes §2 row 2 and serves as the mechanical reference
  for §4 rows 16.3-16.6.
- [`docs/milestone-15-api-mapping.md`](milestone-15-api-mapping.md) —
  reference-doc shape this doc mirrors.
- [`wit-packages/wasi-nn/`](../wit-packages/wasi-nn/) — vendored WIT
  landed by 16.1.
- [`wit-packages/host-tvm-runtime/`](../wit-packages/host-tvm-runtime/) —
  the Layer-1 primitive the satisfier imports.
- [`crates/tvm-runtime-component/`](../crates/tvm-runtime-component/) —
  the compute-path crate the satisfier plugs onto.
- [`crates/inference-provider-tvm/`](../crates/inference-provider-tvm/) —
  the sibling adapter crate whose parsing + dtype-coercion patterns
  the M16 satisfier borrows shape (implementation is independent per
  plan doc §5.6.a; no dependency edge).
- [`docs/host-tvm-runtime-plan.md`](host-tvm-runtime-plan.md) — design
  notes for `session::load` + `session::run` semantics the satisfier
  consumes.
- [ADR-0004 — host:compute layered targets](adr/0004-host-compute-targets.md)
  — the Layer-1 / Layer-2 / Layer-3 stack `wasi:nn` sits atop.
- [`WebAssembly/wasi-nn@71320d9`](https://github.com/WebAssembly/wasi-nn/tree/71320d95b8c6d43f9af7f44e18b1839db85d89b4) —
  authoritative WIT source pinned by 16.1.
