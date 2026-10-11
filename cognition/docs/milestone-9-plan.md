# Milestone 9 — Alternative Provider (TVM/AOT) Plan

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: docs/architecture.md Part I §18 Milestone 9 — "Investigate
replacing ORT Web with TVM/AOT or another provider. The semantic API
must remain unchanged."

This is a plan, not the work itself. Reads on top of
[`milestone-5-completion.md`](milestone-5-completion.md) (the M5
baseline the M9 output gets compared against),
[`milestone-7-completion.md`](milestone-7-completion.md) §3 (the
"`ort` can't build for wasm32-wasip1" finding — TVM likely has the
opposite property, worth checking), and
[`docs/architecture.md`](architecture.md) Part II (the entire document,
which proposes TVM as the eventual compiler layer for AI in this
project — read end to end).

Same discipline as the M4/M5/M7 plans: opinionated defaults everywhere,
open questions called out for user input. TVM's complexity warrants
more space than earlier plans; the plan spends §2 on a TVM
desk-research pass before the load-bearing decisions in §3, and calls
out where `docs/architecture.md` Part II's assumptions no longer match
current TVM.

---

## 1. Definition of done

Milestone 9 is done when all of the following hold — same acceptance
criterion as `docs/architecture.md` Part I §11 spelled out for a real
provider swap:

1. **Application: unchanged.** The React app (`web/src/App.jsx`,
   `web/src/main.jsx`, `web/src/speech.js`) and the WasmOS embedder
   CLI (`crates/inflect-component-wasmos-host/`) compile and run with
   zero diff attributable to M9. The one exception is provider
   selection (a build-time Cargo feature — §3.5) that flips which
   provider the embedder wires up.
2. **`wit/speech.wit`: unchanged.** Byte-identical to Milestone 3.
3. **`wit/inference.wit`: unchanged.** Byte-identical to Milestone 5.
   Every load-bearing choice in that WIT (typed tensor variant, named
   graphs, named inputs/outputs, coarse errors, provider-cached
   sessions) survives without amendment. If it doesn't, the M5
   abstraction is wrong and this milestone stops for a redesign.
4. **Inflect semantic behavior: unchanged** in the M4/M5 sense —
   *perceptual* equivalence, not bit-exact. M5 got bit-exact against
   M4 (`65c75c8498be18675f140118953cb406`) because the provider was
   the same ORT version; M4 already documented ~1.6% samples
   differing by ≤2/i16 vs. the Node CLI baseline from `onnxruntime`
   version drift ([`milestone-4-completion.md`](milestone-4-completion.md)
   §4). A different tensor compiler produces different fusion,
   different SIMD, different last-bits. The M9 gate is the same
   tolerance-band structure the M4 e2e test already uses: same
   length, same sample count, ≤5% samples differ by ≤4 on i16,
   RMS ≤ 1.0.
5. **Inference provider: replaced.** New
   `crates/inference-provider-tvm/` (§3.2) satisfies
   `tegmentum:ai/inference` using a TVM-produced AOT artifact for
   at least one Inflect model (nano — §3.7). The ORT provider
   stays in-tree as the working baseline (§5).
6. **The M7.5 embedder gains a TVM-backed native inference path.**
   Same shape as its current ORT-backed path; embedder picks one at
   build time. Composition (`scripts/compose.sh`) is unchanged —
   composition is guest-side, provider selection is embedder-side.
7. **A completion doc `docs/milestone-9-completion.md`** reconciles
   plan vs. actual and records the perceptual-equivalence numbers.

**Non-goals for Milestone 9:**

- **Browser TVM.** Requires either TVM-produced wasm inside the jco
  bundle or a TVM equivalent of `host:onnx-runtime`. §3.1 keeps M9
  provider-native-only, same shape as the M7 ort finding.
- **WebGPU.** Part II §6/§7/§20 defer WebGPU to a later phase behind
  a separate compute-WIT design.
- **The `host:*-runtime` interface family** (M7 follow-up per
  [`milestone-7-completion.md`](milestone-7-completion.md) §7).
  Orthogonal WIT-design task; §3.4 keeps it separate.
- **Any TVM upstream contributions.** If a required operator is
  missing, this milestone stops and asks; doesn't ship TVM patches.
- **Autotuning / MetaSchedule.** M9 targets correctness, not
  performance. Default schedules, measure, report. Tuning is a
  follow-up.
- **Milestone 10** (second workload — `transcribe()`/`detect()`).
- **Part II §13 model-manifest** with multiple compiled variants.
  One variant (baseline CPU) answers M9's question.

---

## 2. TVM desk-research pass

Milestone 9's decisions rest on empirical facts about TVM that aren't
obvious from `docs/architecture.md` Part II alone. This section
captures what a desk-research pass turned up (no TVM install,
compilation, or artifact production — that's sub-task 9.1). Where
Part II's assumptions no longer match current TVM, the delta is called
out explicitly.

### 2.1 TVM's frontend — does it consume ONNX?

**Yes, via `tvm.relax.frontend.onnx.from_onnx`.** The pipeline is:

```
onnx.ModelProto  →  Relax IR  →  compile  →  target artifact
                    (dataflow, functional)
```

As of TVM 0.25 (2026-06-19, current stable release), the Relay
frontend has been removed from the main branch; Relax is the sole
supported IR going forward. Relax's ONNX frontend was claimed at
introduction to cover every operator Relay could handle
([apache/tvm main branch PR history](https://github.com/apache/tvm)).

**Operator coverage for Inflect nano** — cross-checked against a
running Python script that enumerated the ops in both graphs:

| Graph | # nodes | Ops in use |
| --- | ---: | --- |
| `encoder.onnx` (3.5 MB) | 1413 | Add, Cast, Ceil, Clip, Concat, Constant, ConstantOfShape, Conv, CumSum, Div, Equal, Exp, Gather, LayerNormalization, Less, MatMul, Mul, Pad, Pow, Range, ReduceMax, ReduceSum, Relu, Reshape, Shape, Slice, Softmax, Split, Squeeze, Sub, Transpose, Unsqueeze, Where |
| `decoder.onnx` (12 MB) | 979 | Add, Concat, Constant, ConstantOfShape, Conv, ConvTranspose, Div, Exp, LeakyRelu, Mul, Neg, Shape, Sigmoid, Slice, Split, Sub, Tanh |

Opset 17 on both. All 40 unique operators appear in TVM's Relax ONNX
frontend class list (spot-checked via
[`python/tvm/relax/frontend/onnx/onnx_frontend.py`](https://github.com/apache/tvm/blob/main/python/tvm/relax/frontend/onnx/onnx_frontend.py)
— every op in the table above has a matching `class` in that file,
including `ConvTranspose`, `LayerNormalization`, `CumSum`, `Range`,
`ReduceMax`/`ReduceSum`, and `Where`).

Two "watch this space" items:

- **`ConvTranspose`** is the operator most likely to bite. The
  decoder is dominated by it (waveform upsampling), and TVM's
  implementations of upsampling convolutions have historically lagged
  ONNX Runtime's in both correctness edge cases and quality of
  generated code. Verify numerically in 9.1.
- **`LayerNormalization`** landed as an opset-17 op; some TVM issue
  history through 2025 mentions bias-optional edge cases
  ([apache/tvm issues](https://github.com/apache/tvm/issues)).
  Inflect's LayerNorm uses both scale and bias (standard VITS
  encoder), so this shouldn't hit that path — verify in 9.1.

**Verdict for §2.1:** the Inflect ONNX graphs are plausibly
compilable through TVM's current Relax ONNX frontend. Not certain
until 9.1 actually compiles them.

### 2.2 TVM's backend — what does AOT produce?

For a `target="llvm -mtriple=wasm32-wasi"` build with the AOT
executor: TVM's LLVM backend emits an LLVM object → linked into a
`.wasm` module containing generated tensor-kernel functions plus an
AOT-mode `main` PackedFunc that owns the fixed forward-pass driving
logic (no interpreter loop — that's the AOT vs. Graph Executor
difference). Model weights are either embedded as `rodata` (via
`--system-lib`) or shipped as an external `.params` file loaded at
runtime.

TVM's own 2020 blog
([Compiling Machine Learning to WASM and WebGPU with Apache TVM](https://tvm.apache.org/2020/05/14/compiling-machine-learning-to-webassembly-and-webgpu))
claims "a single WASM file," but targets Emscripten + WebGPU. The
pure wasi-sdk CPU build is younger and less documented; verify
actual shape in 9.1.

**Plan for:** one `.wasm` per graph + optional `.params` sidecar +
`config.json` (unchanged from ORT). Two graphs → two `.wasm`.

### 2.3 TVM's runtime — self-contained, or library required?

**Not self-contained.** Compiled artifacts assume a TVM runtime in
the host process, supplying `TVMBackendPackedCFunc` plumbing, the
memory allocator, DLTensor/device abstraction, and system-library
registration for the compiled module. The runtime is a C library
with a Rust binding at `rust/tvm-rt/` in-tree; ~hundreds of KB
stripped.

**Implication:** the M9 provider can't just load a `.wasm` and go.
It must link against a TVM runtime library at build time. §2.4
covers the two choices there.

### 2.4 `tvm-rt-wasm` — what is it, and how current?

**Prior art, effectively abandoned.** From
[`yanghaku/tvm-rt-wasm`](https://github.com/yanghaku/tvm-rt-wasm)
and confirmed via GitHub's API:

- Language: C. Coverage: TVM runtime core, Graph Executor, AOT
  Executor, Relay VM, Relax VM, CPU, CUDA, WebGPU. Build paths:
  wasi-sdk (CPU) and Emscripten (browser + WebGPU).
- **Last commit: 2023-08-03.** 13 stars, 1 fork. License Apache-2.0.

**This is the load-bearing delta from `docs/architecture.md` Part II.**
Part II §6/§18 treat `tvm-rt-wasm` as a live starting point. In
practice it's been dormant since 2023 while upstream TVM has released
seven versions (v0.20 through v0.25). Adopting it today means
picking up a snapshot that predates most current Relax IR work and
almost certainly won't consume TVM 0.25's Relax AOT output
unmodified.

Consequence: **use TVM's own native runtime (via `rust/tvm-rt/`)
for M9.** The M7.5 embedder already runs `ort` natively; adding a
TVM native path is architecturally identical. Nothing requires the
TVM runtime itself to be wasm — see §3.1.

### 2.5 Toolchain complexity

TVM's build environment is heavier than `ort`'s: native LLVM 18+,
Python 3.9+ (the ONNX→Relax frontend is Python-only), and TVM's own
Python package + native C++ core (a ~30-minute clean build, or a
lighter `pip install apache-tvm` when a matching wheel exists).
Part II §3/§11/§16 explicitly allow this — compile is a
developer/CI activity, not deployment. For M9 the build environment
lives on the developer laptop; no CI dependency. Risk called out in §8.

### 2.6 Where Part II is out of date

Two places `docs/architecture.md` Part II should be read with a
2026 lens:

- **`tvm-rt-wasm` as "the runtime."** Part II §6/§18 treat it as
  the natural starting point. §2.4: it's a 2023 snapshot with 13
  stars and no maintenance. Prefer TVM's own native runtime for M9;
  the wasm-side runtime question stays open.
- **"Single WASM file" for wasm CPU targets.** Part II §11 leans on
  a 2020 blog whose story is Emscripten-flavored. The actual
  wasi-sdk CPU AOT artifact shape gets measured in 9.1, not assumed.

Neither invalidates Part II's central argument — TVM as a build-time
compiler producing small deployment artifacts behind an unchanged
WIT. Both mean §3.1's provider-lives-where question is more open
than a naive reading of Part II suggests.

---

## 3. Load-bearing decisions

Same shape as M4/M5/M7 plans: alternatives called out, chosen with
rationale, deferrals named.

### 3.1 The TVM runtime lives natively, not composed into wasm

**Chosen:** the TVM runtime lives on the embedder's native side, same
architectural position as `ort` occupies today via
[`crates/inflect-ort-kernel/`](../crates/inflect-ort-kernel/) +
[`crates/inflect-component-wasmos-host/`](../crates/inflect-component-wasmos-host/).
The TVM-compiled model artifacts (`.wasm`, `.so`, or `.o` — measured
in 9.1) live on disk and are consumed by the native TVM runtime the
M9 embedder is linked against.

**Alternatives:**

| Option | Pro | Con |
| --- | --- | --- |
| **Native TVM runtime, model artifact on disk (chosen).** | Same shape as ORT provider — the M7 discovery that native-C capabilities belong on the host and portable-Wasm belongs in components (M7 completion §8) applies identically. Fastest to a working M9. | The compiled `.wasm` never actually executes inside the WasmOS composition. Doesn't test the "TVM produces portable wasm" story. |
| Compose the TVM-produced wasm into `inflect.composed.wasm` via `wac plug`. | Would test the full Part II vision. | Requires (a) a wasm-side TVM-compatible runtime (`tvm-rt-wasm` stale, custom = scope creep), (b) `inference-provider-tvm.wasm` importing that runtime, and (c) the composed artifact loading the TVM `.wasm` — three problems M9 isn't the milestone to solve. |
| TVM runtime compiled to wasm alongside the model, linked internally into `inference-provider-tvm.wasm`. | One deliverable per model. Matches Part II §13's "the model is a component" phrasing. | Blocked by §2.4. Weeks of C work. |

Rationale: same principle as
[`milestone-7-completion.md`](milestone-7-completion.md) §3's
"partial composition + native ort." M9 answers *does the
inference-provider abstraction survive under a truly different
provider?*, which is orthogonal to *where does the provider live?*.
The chosen shape gives M9 the exact acceptance test:
`inference-provider-ort` (native) ↔ `inference-provider-tvm`
(native), same WIT, same embedder. The wasm-plumbing question is
a follow-up that also needs to solve the `host:onnx-runtime` shape
from M7 completion §7.

### 3.2 New crate `crates/inference-provider-tvm/` paralleling `inference-provider-ort`

**Chosen:** new crate. Same shape as `inference-provider-ort`: a
`cdylib + rlib` where the wasm side is a stub carrying the provider
manifest, and the native rlib re-exports the working implementation.
The native kernel lives in a peer crate `crates/inflect-tvm-kernel/`
alongside `crates/inflect-ort-kernel/`.

**Alternatives:** extending the existing `inference-provider-ort`
crate with a Cargo-feature-gated TVM path munges two providers into
one crate that satisfies one interface, making provider-manifest
metadata conditional for no architectural payoff. A single crate
with both backends compiled in and runtime-selectable doubles the
binary size for a swap that's naturally build-time — this is the
one place Cargo features win over runtime config.

New crate layout, mirroring `inference-provider-ort` verbatim:

```
crates/
├── inference-provider-tvm/           # NEW, parallels inference-provider-ort
│   ├── Cargo.toml                    # wasm cdylib carrying the manifest
│   ├── provider-manifest.json
│   ├── README.md
│   └── src/lib.rs                    # #[link_section] manifest embed; wasm-side stub
└── inflect-tvm-kernel/               # NEW, parallels inflect-ort-kernel
    ├── Cargo.toml                    # native rlib
    └── src/
        ├── lib.rs                    # re-exports invoke, LoadedModel, etc.
        ├── loaded.rs                 # LoadedModel — one bundle: {encoder.wasm, decoder.wasm, config.json, params?}
        └── invoke.rs                 # Rust wrapping of TVM's runtime C API for inference
```

The `LoadedModel` / `invoke` API surface matches
[`crates/inflect-ort-kernel/src/onnx.rs`](../crates/inflect-ort-kernel/src/onnx.rs)
1:1 by design — same `GenericTensor` / `GenericNamedTensor` /
`GenericInferenceError` types, same `graphs()` / `input_names()` /
`metadata()` / `invoke()` methods. That's what makes the swap in the
embedder a one-line edit.

Provider manifest (`provider-manifest.json`) declares:

```json
{
  "$schema": "wasmos-provider-manifest/v1",
  "name": "inference-provider-tvm",
  "provides": ["tegmentum:ai/inference"],
  "requires": ["wasm:mvp", "wasi:filesystem?"],
  "enhanced-by": ["component-model", "wasi:preview2", "cap:tvm-runtime"],
  "priority": 90
}
```

Priority 90 (vs. 100 for ORT) makes ORT the default when both are
present — Milestone 9's swap is opt-in until it earns its default
via evidence. `cap:tvm-runtime` is a new `enhanced-by` tag mirroring
`cap:onnx-runtime`; add it to the WasmOS `wit/deps/wasmos-runtime/info.wit`
standard-names table if that gate exists (verify in 9.5).

### 3.3 Model artifact format — TVM-produced binaries, not compile-at-load

**Chosen:** TVM-compiled artifacts checked in to a sibling directory
alongside the ONNX files. Neither replaces the other.

```
inference-nodejs/models/nano-tvm/     # NEW, for M9
├── encoder.wasm                      # TVM AOT output (or .so; measure in 9.1)
├── encoder.params                    # optional, if not embedded
├── decoder.wasm
├── decoder.params
└── config.json                       # byte-identical to ORT model dir
```

Alternatives: ONNX-then-compile-at-runtime would drag the full
Python + LLVM + TVM stack into every deployed host, directly
violating Part II §3 ("out of scope: TVM compiler deployment") and
§11. The Part II §13 model-manifest with multiple compiled variants
(`baseline.wasm`, `simd.wasm`, `webgpu.wasm`) is the eventual right
answer but requires FeatureCreature-shaped capability selection that
doesn't exist yet.

The TVM compile step ships as `scripts/tvm-compile.py` under
`crates/inflect-tvm-kernel/scripts/`, run manually to regenerate the
sidecar. Named as a follow-up: automate via `just`/CI when M9's TVM
version pin needs regular refresh.

### 3.4 Deferring `host:onnx-runtime`

**Chosen:** leave `host:onnx-runtime` out of M9. It's a separate
WIT-design task tracked in
[`milestone-7-completion.md`](milestone-7-completion.md) §7.

Rationale: `host:onnx-runtime` is what would let the *composed
artifact* satisfy `tegmentum:ai/inference` through a wasm-side
provider that delegates the actual compute to a `host:*` interface
implemented by the embedder. It's a real WIT — a small, focused
"portable-C library exposed as a WasmOS capability" surface, patterned
on `host:wasmtime`.

Two reasons to keep it separate from M9:

1. **M9's question is "does the abstraction hold?"** not "how do we
   physically move ORT into wasm?" Doing both at once conflates two
   independent findings.
2. **Its natural pair is `host:tvm-runtime`, not just
   `host:onnx-runtime`.** If M9 finds that TVM works and we want the
   composed artifact to run under either provider, we need a family
   of `host:<runtime>` interfaces designed together. That's a bigger
   WIT-shape task than M9's budget.

Named as an M9 follow-up in the completion doc.

### 3.5 Provider selection at build time — Cargo feature on the embedder

**Chosen:** a Cargo feature on `crates/inflect-component-wasmos-host/`
gates which provider crate is depended on and which native kernel is
wired into the embedder's `tegmentum:ai/inference` implementation.

```toml
[features]
default = ["provider-ort"]
provider-ort = ["dep:inflect-ort-kernel"]
provider-tvm = ["dep:inflect-tvm-kernel"]
```

Inference implementations get `#[cfg(feature = ...)]` blocks; a
compile-time assert enforces exactly-one.

Alternatives: a runtime CLI flag doubles the embedder binary to
link both providers with no acceptance-test payoff. Using WasmOS
resolver priority is meaningful only if the composed-artifact TVM
path exists (which §3.1 says it doesn't for M9).

The e2e tests get compile-time forked by the same feature — one
test per provider, each asserting perceptual equivalence against
M5's baseline using the same tolerance-band shape as
[`crates/inflect-component-host/tests/e2e.rs`](../crates/inflect-component-host/tests/e2e.rs).

### 3.6 The M7.5 embedder gains a TVM path — no new embedder crate

**Chosen:** extend the existing
[`crates/inflect-component-wasmos-host/`](../crates/inflect-component-wasmos-host/)
embedder with the TVM path. No new embedder crate.

Rationale: the M7.5 embedder is the WasmOS embedder. It's where the
inference-provider seam is wired into wasmtime — a peer-provider
swap belongs at exactly that layer. Duplicating the whole embedder
(`inflect-component-wasmos-host-tvm/`) would give us two copies of
the ~200 lines of wasmtime + composition + WAV encoding that have
nothing to do with the provider swap.

The vanilla-wasmtime embedder
([`crates/inflect-component-host/`](../crates/inflect-component-host/))
stays as the M5 baseline for the M4/M5/M7 tolerance-band tests.
Milestone 9 doesn't touch it.

### 3.7 M9 targets nano only, deferring micro

**Chosen:** M9 targets **nano** (the smaller Inflect model — ~15 MB
of ONNX). Micro (~36 MB, more decoder complexity, `use_sdp=true`
path) is a follow-up.

Rationale, in decreasing order:

- Faster iteration. TVM compile times for a 1400-node encoder + 979-node
  decoder are non-trivial (~minutes per graph on default schedules,
  more with autotuning). Two models doubles that cost through every
  9.2 iteration.
- Nano is the model every M4/M5/M7 baseline was measured against,
  including the M7 bit-exact-MD5 gate. The perceptual-equivalence
  comparison is head-to-head with the most data.
- Nano's decoder doesn't take `noise_scale_w` (the M5 optional-input
  path). One fewer edge case in the tensor conversion.
- If TVM handles nano correctly, micro is a scale-up test — same code
  paths, larger graphs. Landing micro is a natural follow-up commit
  (§4.7 flags it).

Alternatives: micro-only (rejected — baselines are all in nano), both
(rejected — 2x cost for the same architectural signal). Testing
against both from day one is the wrong shape.

### 3.8 What doesn't change

- `wit/speech.wit` — Milestone 3 contract.
- `wit/inference.wit` — Milestone 5 contract. **This is the load-
  bearing invariant of M9.**
- `wit/world.wit` — no new imports or exports; the TVM provider
  satisfies the existing `tegmentum:ai/inference` import in
  `world inflect-partial`.
- [`crates/inflect-component/`](../crates/inflect-component/) — the
  semantic pipeline. Zero code changes; the M4/M5/M7 lib tests
  remain the source of truth for the pipeline math.
- [`crates/inflect-ort-kernel/`](../crates/inflect-ort-kernel/) — the
  ORT provider stays as the working baseline (§5).
- [`crates/phonemizer-provider-piper/`](../crates/phonemizer-provider-piper/)
  — the M4.6 espeak-ng-in-wasm phonemizer. M9 doesn't touch the
  phonemization boundary; text-to-IPA remains handled component-side.
- [`crates/inflect-component-host/`](../crates/inflect-component-host/)
  — the vanilla-wasmtime CLI driver. Regression control.
- `scripts/compose.sh` — the M7 `wac plug` recipe. Provider selection
  is embedder-side; composition is guest-side. Independent.

---

## 4. Sub-task breakdown

Eight sub-tasks + a completion doc. Numbers are order, not parallel —
9.2 blocks 9.3 blocks the rest.

**Status (post-execution — filled in by the completion doc):**

| # | Status | Notes |
| --- | --- | --- |
| 9.1 | ⚠️ partial | pip wheel install (`apache-tvm 0.25.0.post1`) worked; decoder compiles via `tvm_compile.py`; encoder blocked by three TVM 0.25 Relax ONNX frontend bugs — see milestone-9-completion.md §3. |
| 9.2 | ✅ landed | `crates/inflect-tvm-kernel/` with parallel API surface; `invoke` returns Unsupported pending 9.6 unblock. |
| 9.3 | ✅ landed | `crates/inference-provider-tvm/` — 134,741 bytes wasm, manifest custom section at 301 bytes. |
| 9.4 | ✅ landed | Cargo feature `provider-ort` (default) / `provider-tvm`; compile-time assert; `wasmos-inspect` reflects the build. |
| 9.5 | ✅ landed | `wasmos-inspect` enumerates both wasm-side manifests + build-selected native provider. |
| 9.6 | ⚠️ partial | `tests/e2e_tvm.rs` gated on `feature = "provider-tvm"` — partial-spike verification passes; full tolerance-band gate blocked on 9.1 encoder issue. |
| 9.7 | ⏭️ deferred | Micro path deferred per plan §3.7 & §9.7 — same pipeline, likely same encoder block. |
| 9.8 | ✅ landed | This completion doc. |

### 9.1 — TVM toolchain setup + reconnaissance compile

- Install TVM 0.25 (current stable): prefer `pip install apache-tvm`
  if a wheel exists for macOS arm64; otherwise build from source per
  the TVM install docs. Plus LLVM 18 (`brew install llvm@18`) and
  Python 3.9+.
- Compile nano's encoder end-to-end through
  `tvm.relax.frontend.onnx.from_onnx`, target
  `llvm -mtriple=wasm32-wasi` with the AOT executor.
  Reconnaissance: observe actual artifact shape (file count, sizes,
  imported runtime symbols) and confirm every operator lowers.
- Repeat for the decoder. `ConvTranspose` is the operator most
  likely to bite (§2.1).
- If any operator fails, stop and file a decision request.
- Deliverable: `scripts/tvm-compile.py` under
  `crates/inflect-tvm-kernel/scripts/`, takes an ONNX model
  directory and produces a TVM sidecar directory. Manual, no build
  integration.

Non-goals for 9.1: no Rust integration, no correctness verification,
no autotuning.

### 9.2 — `crates/inflect-tvm-kernel/` — native TVM runtime wrapper

- New native-only crate (no `cdylib`), same shape as
  [`crates/inflect-ort-kernel/`](../crates/inflect-ort-kernel/).
- Wraps the TVM runtime C API through the upstream `rust/tvm-rt/`
  crate (path-dep against a local checkout if crates.io doesn't
  ship a compatible release at execution time).
- `LoadedModel::load_from_dir` reads `{encoder.wasm, decoder.wasm,
  config.json}` + optional `.params` and instantiates one runtime
  module per graph. `invoke` builds `DLTensor`s per named input,
  runs, extracts outputs.
- Same `GenericTensor` / `TensorPayload` / `GenericInferenceError`
  types as `inflect-ort-kernel` — plain-Rust mirrors of the WIT
  variants, not backend-specific. Only Float32 and Int64 need
  wiring (per the coverage in
  [`inflect-ort-kernel/src/onnx.rs`](../crates/inflect-ort-kernel/src/onnx.rs)
  lines 133–195).
- If TVM's PackedFunc calling convention wants positional args, map
  by-name → by-position at load time using the graph's declared
  input list.
- Deliverable: `cargo test -p inflect-tvm-kernel` — one smoke test,
  loads one model, runs one encoder invocation with fixed inputs,
  expects non-error.

### 9.3 — `crates/inference-provider-tvm/` — WasmOS-native provider component

- New crate. Same shape as
  [`crates/inference-provider-ort/`](../crates/inference-provider-ort/):
  `cdylib + rlib`, `#[link_section = "wasmos-provider-manifest"]`,
  `provider-manifest.json` sidecar. Wasm-side `invoke` stubbed
  (same M7.2 rationale). Priority 90.
- `cargo component build --release` produces
  `inference_provider_tvm.wasm`; `wasm-tools objdump` confirms the
  manifest section.

### 9.4 — Rewire the M7.5 embedder for provider selection

- Add `provider-ort` (default) and `provider-tvm` Cargo features to
  [`crates/inflect-component-wasmos-host/Cargo.toml`](../crates/inflect-component-wasmos-host/Cargo.toml).
  `compile_error!` on both.
- Wire the corresponding kernel into the embedder's `HostModel` /
  inference impls per feature.
- Model name resolution: `"inflect-nano"` → `--model-dir` under ORT,
  → `${model_dir}/../nano-tvm/` (or a `--tvm-model-dir` CLI arg —
  decide during execution) under TVM.
- No runtime `--provider` flag; selection is build-time.

### 9.5 — Compose + verify at the resolver level

- No changes to `scripts/compose.sh` — composition remains guest-side;
  the TVM provider participates on paper but the embedder doesn't
  load it via composition (same as ORT per
  [`milestone-7-completion.md`](milestone-7-completion.md) §3).
- Run `wasmos-inspect` against a model directory containing both
  provider manifests. Expected: ORT default (priority 100), TVM in
  the `providers()` list at priority 90. If `wasmos-inspect` doesn't
  handle multiple manifests for the same interface yet, extend it.
- If `cap:tvm-runtime` needs registering in
  `/Users/zacharywhitley/git/wasmos/wit/deps/wasmos-runtime/info.wit`,
  either upstream it or drop the `enhanced-by` line from the
  manifest until it's registered (same escape hatch as
  [`milestone-7-plan.md`](milestone-7-plan.md) §3.6).

### 9.6 — E2E test through the TVM path

- `crates/inflect-component-wasmos-host/tests/e2e_tvm.rs` gated on
  `feature = "provider-tvm"`. Same baseline sentence, same seed=7,
  same nano model. Tolerance-band structure from
  [`crates/inflect-component-host/tests/e2e.rs`](../crates/inflect-component-host/tests/e2e.rs):
  same length, same sample count, ≤5% samples differ by ≤4 on i16,
  RMS ≤ 1.0.
- Log MD5 unconditionally; bit-exact match would be surprising.
- If tolerance-band fails, completion doc records the diff and
  either widens the tolerance (with justification) or files a
  decision request.

### 9.7 — Micro model follow-up (deferred; noted here for cross-reference)

Compile micro through the same pipeline; same tolerance gate against
M5's micro baseline (M5 completion §4 only measures nano — a micro
baseline may need capturing first). Named as a follow-up, not sub-tasked
here.

### 9.8 — Completion doc

- `docs/milestone-9-completion.md` in the same shape as the earlier
  completion docs.
- Update this plan doc's §4 with landing commits per sub-task.
- Cross-link from
  [`milestone-7-completion.md`](milestone-7-completion.md) §7 to
  the M9 completion for the closed alternative-provider gate.

---

## 5. Migration story: what happens to `inference-provider-ort`?

**Chosen:** the ORT provider stays in-tree as the working baseline,
indefinitely. The TVM provider joins as a peer, not a replacement.

Three reasons:

- **Regression control.** The M5 bit-exact baseline
  (`65c75c8498be18675f140118953cb406`) is anchored on ORT. Future
  "did we break something?" questions need a ground truth that isn't
  itself under test.
- **The abstraction needs on-going evidence.** M9's acceptance test
  is that both providers work. Deleting one afterward would leave no
  on-going proof that the abstraction still holds.
- **Deployment target diversity.** ORT wins on WebGPU maturity via
  `onnxruntime-web`; TVM wins on footprint and portable-wasm story.
  Both present is the model, not an accident.

The `inflect-ort-kernel` and `inflect-tvm-kernel` crates live side
by side; same for the provider crates. Nothing becomes vestigial.

---

## 6. Testing strategy

Same three-tier structure as M4/M5/M7:

### Tier 1: Existing tests unchanged.

Every one of the 32 lib + 3 host + 1 vanilla e2e + 1 wasmos e2e
tests continues to pass unmodified. No change to `wit/*.wit` means
no change to bindings; no change to
[`crates/inflect-component/`](../crates/inflect-component/) means no
change to the pipeline math. If any existing test breaks, something
in M9's plumbing leaked back into the shared code path — stop and
fix.

### Tier 2: New TVM-path smoke tests.

- `cargo test -p inflect-tvm-kernel` — one smoke test in 9.2. Loads
  one compiled model and runs one encoder invocation with fixed
  fake inputs, expects a non-error return.
- `cargo test -p inference-provider-tvm --features native` — a
  micro-test that instantiates the rlib re-exports and confirms the
  manifest bytes match `provider-manifest.json`. Mirrors what the
  existing `inference-provider-ort` tests do.

### Tier 3: End-to-end perceptual-equivalence.

- `cargo test -p inflect-component-wasmos-host --no-default-features
  --features provider-tvm --test e2e_tvm` runs the baseline sentence
  through the TVM path and asserts tolerance-band match against the
  M5 baseline.
- Tolerance band: same shape as
  [`crates/inflect-component-host/tests/e2e.rs`](../crates/inflect-component-host/tests/e2e.rs)
  — same length, same sample count, ≤5% samples differ by ≤4 on
  i16, RMS ≤ 1.0. This is what
  [`milestone-4-completion.md`](milestone-4-completion.md) §4 called
  "perceptual equivalence" and what the M9 gate requires (§1 gate 4).
- Bit-exact match would be surprising but is logged
  unconditionally — TVM's default schedules produce different
  fusion and vectorization than ORT's, so numerical differences at
  the last few bits are expected. If numerical differences are
  *larger* than the tolerance band, the completion doc's job is to
  quantify them, hypothesize (autotuning? default schedule quirk?
  `ConvTranspose` implementation?), and either widen the tolerance
  band with justification or file a decision request.

Golden vectors from the M4/M5 pipeline (RNG bit-exact,
`normalize_text` cases, `n2words` cases) live in the shared Inflect
crate and are provider-independent; they don't need to be re-run at
the M9 layer.

Nothing about the M9 pass depends on CI. The e2e test skips
gracefully when either the ONNX models or the TVM-compiled
artifacts aren't present — same pattern the M4/M5/M7 e2e tests
already use.

---

## 7. Decisions (all four questions answered)

Four calls needed before implementation. All four went with the
plan's recommendation:

1. **Provider physical location: native, embedder-linked.** Same
   shape as the current ORT provider; matches the M7 finding
   (native-C-linked capabilities belong on the host). The
   wasm-composed alternative would require reviving stale
   `tvm-rt-wasm` (§2.4) or writing a wasm-side runtime — weeks of
   work.
2. **Provider selection: Cargo feature at build time.** Smallest
   binary; matches the M7.5 embedder's shape and the "composition
   happens at build/boot time" architectural principle
   (ADR-0001 hard rule 8).
3. **Model target: nano only for M9.** Micro follows as §9.7 if
   nano succeeds — same compilation pipeline. Nano is the model
   every M4/M5/M7 baseline was measured against.
4. **`host:*-runtime` interface family: defer to a separate
   milestone.** Its natural pair is `host:tvm-runtime`; the family
   deserves its own WIT-design milestone rather than being folded
   into an acceptance test.

Anything else the plan makes without pre-decision.

---

## 8. Risks and unknowns

Real risks that could reshape or stall M9. Not blockers — things
worth watching.

- **TVM toolchain setup takes days, not hours.** Python + native-C++
  + LLVM dance. The `pip install apache-tvm` wheel path isn't
  always available on macOS arm64; from-source is a documented
  ~30-minute clean build plus environmental setup. Mitigation: 9.1
  is a spike, not a fixed-time task; hard blockers stop the
  milestone and ask.

- **`ConvTranspose` correctness in TVM.** The Inflect decoder is
  dominated by upsampling `ConvTranspose`s. TVM's historical
  implementations have had correctness edge cases and code-quality
  gaps vs. ORT. If the tolerance-band test fails on decoder outputs,
  this is the first place to look; 9.2's smoke test can isolate
  encoder vs. decoder.

- **`tvm-rt-wasm` is stale (§2.4).** Any future wasm-composed-provider
  milestone that plans to fork it should note the 2023 snapshot
  probably can't consume TVM 0.25's Relax AOT output without
  significant modification.

- **TVM's default schedules may leave 5–10× perf on the table.**
  Autotuning (MetaSchedule) is where TVM's advertised performance
  wins live. M9's gate is correctness; the completion doc should not
  read as "TVM is slower than ORT" without noting the untuned
  baseline. A tuning follow-up is a natural Phase 5 (Part II §27).

- **Rust `tvm-rt` binding freshness.** Upstream TVM ships
  `rust/tvm-rt/` in-tree but doesn't publish it regularly to
  crates.io. Path-dep against a local checkout is the escape hatch
  (same shape as the M7 plan's wasmos path deps).

- **Model-artifact size may balloon.** TVM's compiled `.wasm` for a
  1400-node encoder isn't guaranteed to be smaller than the ONNX;
  2–3× is plausible with embedded weights. Not a gate; useful data
  the completion doc records.

- **`ort`-shaped linking woes reproduce for TVM.** The
  `PKG_CONFIG_PATH=` workaround from M4 §5 (now spelled
  `LIBONNXRUNTIME_NO_PKG_CONFIG=1` per the M10.6 hygiene round)
  exists because Homebrew's onnxruntime shadows `ort`'s bundled
  binary. TVM's native runtime has its own pkg-config story; expect
  a similar tussle if TVM is installed via both brew and source.

- **Milestone budget.** If 9.1 takes multiple days (toolchain) and
  9.2 discovers a `ConvTranspose` correctness gap requiring upstream
  engagement, M9 could easily balloon. The honest failure mode is
  "TVM proves viable in principle but needs more than one milestone
  can absorb"; the completion doc should say so rather than slip
  into TVM upstream fixes.

---

## 9. Summary of decisions

Load-bearing choices, all recommended defaults, all overridable:

| # | Decision | Choice |
| --- | --- | --- |
| §3.1 | TVM runtime location | Native, embedder-linked. Not composed into wasm. |
| §3.2 | Provider crate shape | New parallel `inference-provider-tvm/` + `inflect-tvm-kernel/`. |
| §3.3 | Model artifact format | TVM-compiled binaries checked in as sidecar `nano-tvm/` directory. |
| §3.4 | `host:onnx-runtime` scope | Deferred; separate WIT-design milestone. |
| §3.5 | Provider selection | Cargo feature on the M7.5 embedder — build-time. |
| §3.6 | Embedder shape | Extend M7.5 embedder, don't fork. |
| §3.7 | Model target | Nano only for M9; micro as §9.7 follow-up. |
| §5 | ORT provider fate | Stays in-tree indefinitely as regression control. |

Four open questions (§7). All four have recommended answers; all
four are marginal-recommended-default choices with real alternatives
called out, not genuine forks. The chief genuine fork is decision 1
(native vs. wasm-composed provider location); the recommended answer
keeps M9 tractable, the alternative significantly expands scope.

---

## 10. Reference

- [`docs/architecture.md`](architecture.md) Part I §11, §18 (M9) —
  the acceptance-test invariant this milestone tests.
- [`docs/architecture.md`](architecture.md) Part II §1–§30 — the
  TVM/AOT architecture proposal. §2 above records where Part II is
  out of date relative to current TVM (0.25, released 2026-06-19)
  and the effective abandonment of `tvm-rt-wasm` (last commit
  2023-08-03).
- [`wit/inference.wit`](../wit/inference.wit) — the M5 interface that
  must survive M9 byte-for-byte.
- [`crates/inflect-ort-kernel/`](../crates/inflect-ort-kernel/) — the
  provider-parallel that `inflect-tvm-kernel/` mirrors.
- [`crates/inference-provider-ort/`](../crates/inference-provider-ort/)
  — the provider-parallel that `inference-provider-tvm/` mirrors.
- [`docs/milestone-4-completion.md`](milestone-4-completion.md) §4 —
  the ort version-drift discussion; sets the tolerance-band
  expectations M9's e2e test inherits.
- [`docs/milestone-5-completion.md`](milestone-5-completion.md) §4 —
  the M5 baseline MD5 (`65c75c8498be18675f140118953cb406`) M9 is
  measured against.
- [`docs/milestone-7-completion.md`](milestone-7-completion.md) §3 —
  the "`ort` can't build for wasm32-wasip1" finding; the shape of
  the M7 finding that also structures M9's provider-lives-natively
  decision.
- [`docs/milestone-7-completion.md`](milestone-7-completion.md) §7 —
  the deferred `host:onnx-runtime` interface; the natural pair of
  `host:tvm-runtime` that M9 explicitly does not build.
- [Apache TVM 0.25 release notes](https://github.com/apache/tvm/releases/tag/v0.25.0).
- [`yanghaku/tvm-rt-wasm`](https://github.com/yanghaku/tvm-rt-wasm)
  — last commit 2023-08-03; treat as reference not adoption target.
- [Compiling Machine Learning to WASM and WebGPU with Apache TVM](https://tvm.apache.org/2020/05/14/compiling-machine-learning-to-webassembly-and-webgpu)
  — TVM's own 2020 blog post; the "single WASM file" claim is
  Emscripten-flavored, not wasi-sdk.
- [`python/tvm/relax/frontend/onnx/onnx_frontend.py`](https://github.com/apache/tvm/blob/main/python/tvm/relax/frontend/onnx/onnx_frontend.py)
  — source of truth for TVM's current ONNX operator coverage;
  spot-checked against Inflect nano's 40 operators, all present.
