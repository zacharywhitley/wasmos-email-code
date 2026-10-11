# cognition

Semantic AI components for WasmOS. Applications call `synthesize()`,
`transcribe()`, `detect()` — not `load_model()`, `create_tensor()`,
`run_inference()`.

## Get started

- **[docs/getting-started.md](docs/getting-started.md)** — three tracks:
  run the image-classify bench, run LLM chat, embed cognition in your
  Rust project.  `source scripts/setup-env.sh` probes the env matrix
  and exports everything the bench legs need.
- **[docs/bench-baseline-2026-09-10.md](docs/bench-baseline-2026-09-10.md)** —
  latest per-leg baseline numbers (14 of 30 aggregator rows green as of
  this snapshot; SKIP reasons documented per row).
- **[docs/architecture.md](docs/architecture.md)** — full architecture,
  motivation, and implementation plan.
- **[docs/README.md](docs/README.md)** — wire-contract docs (JSON / TOML
  shapes downstream tooling parses).

## First vertical slice

Inflect TTS packaged as a WebAssembly component exporting a
`tegmentum:ai/speech` interface.

```
text -> synthesize() -> audio
```

Model preprocessing, tokenization, tensor construction, inference
orchestration, and waveform postprocessing all live inside the component.
The browser application knows nothing about ONNX, tensors, or WebGPU.

## Layout

```
cognition/
├── docs/
│   └── architecture.md    # design docs (Parts I and II)
├── wit/                    # WIT interface definitions (provisional)
├── wit-packages/           # neutral WIT packages
│   ├── host-onnx-runtime/         # host:onnx-runtime@0.1.0
│   ├── host-tvm-runtime/          # host:tvm-runtime@0.1.0
│   └── host-executorch-runtime/   # host:executorch-runtime@0.1.0
├── crates/
│   ├── inflect-component/                    # M4 Inflect TTS Wasm component
│   ├── inflect-component-host/               # M5 vanilla-wasmtime CLI
│   ├── inflect-component-wasmos-linked/      # Path A: wasmos-runtime driver
│   ├── detect-component/                     # M10 vision component (YOLOv8n)
│   ├── detect-component-wasmos-linked/       # Path A driver for detect
│   ├── embed-component/                      # M11 embed component (nomic)
│   ├── embed-component-wasmos-linked/        # Path A driver for embed
│   ├── embed-e5-component/                   # M12 second embed impl (e5-small-v2)
│   ├── embed-e5-component-wasmos-linked/     # Path A driver for embed-e5
│   ├── inference-provider-ort/               # wasm provider using host:onnx-runtime
│   ├── inference-provider-tvm/               # wasm provider using host:tvm-runtime
│   ├── inference-provider-executorch/        # wasm provider using host:executorch-runtime
│   ├── wasi-nn-executorch-component/         # wasi:nn satisfier atop host:executorch-runtime
│   ├── inflect-ort-kernel/                   # shared native ORT session cache
│   ├── inflect-tvm-kernel/                   # M9 native TVM kernel + compile/tune scripts
│   ├── executorch-runtime-native/            # native host:executorch-runtime impl (wasmtime 47)
│   ├── phonemizer-provider-piper/            # wasm provider (espeak-ng under piper)
│   ├── tokenizer-component/                  # vendored pre-built .wasm from tokenizers-wasm
│   ├── wasmos-host-primitives/               # abstraction-side host:{onnx,tvm}-runtime satisfiers
│   └── wasmos-host-primitives-w48/           # wasmtime-48 bindgen path (shared native impl)
└── web/                    # Vite browser demo (jco-transpiled component)
```

The `wasmos-host-primitives*` crates carry the ADR-0004 Layer-1
`host:onnx-runtime` + `host:tvm-runtime` impls once each; the four
`*-wasmos-linked` consumers install them through the ADR-0029
abstraction pipeline instead of hand-rolling ~250 LOC of the same
bindgen + Host + tensor-conversion slab per crate.

The Q3 dep-discipline revisit retired the four `*-wasmos-host`
regression-baseline crates (`detect-`, `embed-`, `embed-e5-`,
`inflect-component-wasmos-host`) and the `wasmos-host-primitives-w34`
shim that only `inflect-component-wasmos-host` consumed; the
abstraction-path `*-wasmos-linked` siblings own the numerics gates
now.

See `web/README.md` for the browser demo (Milestone 6).

## Status

See `docs/architecture.md` §18 (Part I) for the milestone plan and
§27–28 (Part II) for the parallel inference-runtime workstream.

Milestones 1–12 have landed. Three semantic workloads run end-to-end
against the same `tegmentum:ai/inference` seam:

- **`tegmentum:ai/speech.synthesize()`** — Inflect TTS (nano + micro),
  ORT and TVM providers.
- **`tegmentum:ai/vision.detect()`** — YOLOv8n object detection.
- **`tegmentum:ai/embed.embed()`** — sentence embedding, with **two**
  implementations of the seam (M11 nomic-embed-text-v1.5 and M12
  intfloat/e5-small-v2) reusing the same `wit/embed.wit` byte-identical.

See `docs/milestone-*-completion.md` for per-milestone reconciliation
(the shipping headline table at the bottom of this README lists them).

### What works today, through which path

| Workload | Interface | M5 vanilla-wasmtime host | Wasmos-runtime-linked (Path A) | Browser (jco + ORT-web) |
| :- | :- | :- | :- | :- |
| Inflect TTS (nano + micro) | `tegmentum:ai/speech` | Yes — `inflect-component-host` | Yes — `inflect-component-wasmos-linked` (`inflect.composed.wasm` via `host:onnx-runtime`) | Yes — `web/` speech panel (JSPI required) |
| Detect (YOLOv8n) | `tegmentum:ai/vision` | — | Yes — `detect-component-wasmos-linked` (`detect.composed.wasm` via `host:onnx-runtime`) | — |
| Embed nomic + e5 | `tegmentum:ai/embed` | — | Yes — `{embed,embed-e5}-component-wasmos-linked` (`{embed,embed-e5}.composed.wasm`, embed + tokenizer + inference all plugged) | Yes — `web/` nomic + e5 embed panels (JSPI required) |

The pre-Q3-revisit `Wasmos-host (partial)`, `Wasmos-host (composed +
host:onnx-runtime)`, and `Wasmos-host (composed + host:tvm-runtime)`
columns were retired with the four `*-wasmos-host` crates in the Q3
dep-discipline revisit; the composed-`host:onnx-runtime` shape lives
on through the `*-wasmos-linked` siblings. No TVM composed path is
wired to the linked embedders today (follow-up).

Baselines currently held green:

- Inflect nano/CPU/seed7 wasmtime MD5 `65c75c8498be18675f140118953cb406`
  (M5 baseline; matched on M5 host + wasmos-linked at last check, and
  historically on wasmos-host partial + composed before those crates
  were retired in the Q3 dep-discipline revisit).
- Inflect micro/CPU/seed7 wasmtime MD5 `1c225e0e3c4cdd3566f57faf326ed367`
  (M9.7 baseline; matched on M5 host + wasmos-linked, and
  historically on the retired wasmos-host paths).
- Inflect TVM path — tolerance-band match against ORT on both nano and
  micro through one shape-agnostic bundle. `--trials-per-task 16`
  tuning drops decoder inference from 44.5 s → 0.96 s (46×).
- Detect: canonical `bus.jpg` five-detection set (4 person + 1 bus),
  IoU >= 0.98 vs. Python-ORT reference.
- Embed nomic: cosine 1.000000000 vs. `sentence-transformers` reference
  on the pangram with `search_document:` prefix.
- Embed e5: cosine 1.000000238 vs. `sentence-transformers` reference
  on the pangram with `query:` prefix.

Non-goals still standing: no browser demo for detect; no
transcribe/classify/segment/locate; no TVM bundles for detect or embed;
no runtime-JIT path.

### Perf note — TVM autotuning

The TVM alt-provider is only competitive with ORT once
MetaSchedule autotuning is directed with `--trials-per-task`, not just
a global `--trials` cap. Concrete numbers on a 12-core Apple Silicon
host:

- **Untuned** nano decoder wall clock: ~44.5 s per inference.
- **Tuned (`--tune --trials 5000 --trials-per-task 16`)**: ~0.96 s
  steady-state — a **46× decoder speedup** vs. untuned, and within an
  order of magnitude of ORT's 0.26 s.

The load-bearing dial is `--trials-per-task`: MetaSchedule's batching
concentrates a bare `--trials` budget on a handful of high-FLOP tasks
and leaves the perf-critical `fused_conv1d*` schedules on the DLight
fallback. Set `--trials` to a slack cap (>= N × tasks) and pick N by
available tune-wall budget. Full walkthrough:
[`docs/milestone-9-completion.md`](docs/milestone-9-completion.md)
§5 followup #4 "Trials-per-task probe".

### TVM sidecar bundles

TVM-compiled `encoder.so` + `decoder.so` bundles live in the sibling
`cognition-models` git repo (a proper git repo as of the M9 sidecar
promotion) under `inflect-tvm/<model>/<target>/`, discovered via
`INFLECT_TVM_MODEL_DIR` / `INFLECT_MICRO_TVM_MODEL_DIR`. See
`docs/tvm-sidecar-strategy.md` for the bundle keying and env-var
contract.

## Development

Cargo workspace at the repo root. The Inflect component runs today
under **four execution paths**; every path drives the same
`crates/inflect-component/` code, differing only in how the two
imports (`tegmentum:ai/inference` and `tegmentum:inflect/phonemizer`)
get satisfied.

### Prerequisites

- **Rust stable** (1.85+ — see `rust-toolchain.toml`).
- **`cargo-component` 0.21+** — `cargo install cargo-component`.
- **`wasm-tools`** — `cargo install wasm-tools`.
- **`wac`** — `cargo install wac-cli`. Only needed for the M7 composed
  artifact (`scripts/compose.sh`).
- **Node 20+** — for the M5 host's subprocess phonemizer, and for the
  browser demo's Vite toolchain.
- **Sibling `inflect-tts` checkout** for model artifacts. The Rust
  hosts take `--model-dir`; the browser demo's `web/scripts/copy-models.mjs`
  reaches into `$INFLECT_TTS_ROOT/inference-nodejs/models/nano/`.

`rustup` should pick up `wasm32-wasip2` from `rust-toolchain.toml`;
`rustup target add wasm32-wasip2` if it didn't.

### The execution paths

Five today. The three additional paths listed here through the M7.5 →
Q3-revisit window (the raw-wasmtime `*-wasmos-host` embedder variants:
composed-via-`host:onnx-runtime`, composed-via-`host:tvm-runtime`, and
native-TVM-partial) were retired in the Q3 dep-discipline revisit; the
abstraction-path `*-wasmos-linked` siblings cover the composed
`host:onnx-runtime` shape now.

| # | Path | Crate / dir | What it's for |
| :- | :- | :- | :- |
| 1 | Node CLI (reference) | `inflect-tts/inference-nodejs/` (sibling repo) | JS ancestor; captures golden vectors for the Inflect e2es. |
| 2 | M5 vanilla-wasmtime CLI | `crates/inflect-component-host/` | Fastest local iteration; native ORT + Node subprocess phonemizer. |
| 3 | M6/M11/M12 browser demo | `web/` | End-to-end, no server; jco + onnxruntime-web + `phonemizer` npm. Speech (M6), Embed nomic (M11), and Embed e5 (M12) panels behind a tab bar. Requires JSPI. |
| 4 | Wasmos-runtime-linked (Path A) | `crates/inflect-component-wasmos-linked/` `crates/detect-component-wasmos-linked/` `crates/embed-component-wasmos-linked/` `crates/embed-e5-component-wasmos-linked/` | Loads the FULL composed artifact through the ADR-0029 `wasmos-runtime-api` abstraction; the runtime adapter comes from `wasmos-runtime-select` (wasmtime-LTS by default). `host:onnx-runtime` + `host:artifact-service` satisfied via `wasmos-host-primitives` + `wasmos-artifact-service-host`. Composed-only. See `docs/wasmos-integration-plan.md`. |
| 5 | Adopt-mode browser (wasm-cm interpreter over composed Inflect) | `web/src/runtime/` — `runtime-guest.js`, `transport-impl.js`, `hosts.js`, `wasi-fs-impl.js`, `speech.js` | Ships the wac-composed `inflect.runtime.wasm` (wasi-p2-* Rust shim stack + `inflect_component` + `inference-provider-ort`) alongside the `wasmcm_runtime_guest.wasm` layer-1 CM interpreter and drives them from JS. No jco transpile step — the browser satisfies `wasmos:host/transport@0.1.0`, `wasmos:host/embedder-callbacks@0.1.0`, `wasip2:host/primitives@0.1.0`, and `host:onnx-runtime/runtime@0.1.0` directly. Regression test: `web/test/runtime.test.mjs` (currently skipped pending upstream wasm-cm `borrow<T>` memory-mode lift — see TODO block in that file). |

Node CLI is a sibling repo, not tracked here; the rest all live in this
tree. Every non-Node path drives its workload's `*-component/` crate
verbatim.

#### 1. Node CLI (reference)

Lives at `/Users/zacharywhitley/git/inflect-tts/inference-nodejs/`
(sibling repo — not in this tree). This is the ancestor implementation
that every milestone measures against; MD5 vectors captured here are
the ones `crates/inflect-component-host/tests/e2e.rs` and its M7 twin
compare against. See `docs/milestone-1-baseline.md` for the exact
rig and inputs used to record the baselines.

#### 2. M5 native CLI (`inflect-component-host`)

The fastest local iteration. Runs `inflect_component.wasm` under
vanilla wasmtime, provides `tegmentum:ai/inference` natively via
`ort`, and phonemizes by shelling out to Node (see
`crates/inflect-component-host/scripts/phonemize.js`).

```
cargo component build --release -p inflect-component
LIBONNXRUNTIME_NO_PKG_CONFIG=1 cargo run --release \
    -p inflect-component-host -- \
    --component target/wasm32-wasip1/release/inflect_component.wasm \
    --model-dir /path/to/inflect-tts/inference-nodejs/models/nano \
    --text "A small voice can still have something meaningful to say." \
    --seed 7 \
    --output /tmp/out.wav
```

`docs/milestone-4-completion.md` §4 is the reference for what "works"
means here (bit-exactness vs. perceptual equivalence, timing budget).

#### 3. M6 browser demo (`web/`)

For the "no server, no native binary" story. Vite + jco-transpiled
component + `onnxruntime-web` + `phonemizer` npm. Requires a JSPI-capable
browser (Chrome/Edge 137+; Firefox and Safari don't ship JSPI yet — see
[Warts](#persistent-warts)).

```
cd web && npm ci && npm run models:copy && npm run build:component && npm run dev
```

See [`web/README.md`](web/README.md) for the browser-specific setup,
build pipeline, and how the jco async-mode transpile is wired.

#### 4. Wasmos-runtime-linked embedder (Path A)

Loads the FULL composed artifact through the ADR-0029
`wasmos-runtime-api` abstraction. `scripts/compose.sh` builds the
plain semantic components (`inflect`, `detect`, `embed`, `embed-e5`)
alongside the providers (`inference-provider-ort`,
`phonemizer-provider-piper`, `tokenizer-component`) and runs
`wac plug` to produce the composed `.wasm` bundles the linked
embedders load. The embedder installs `host:onnx-runtime` +
`host:artifact-service` through the abstraction-side satisfiers in
`wasmos-host-primitives` and `wasmos-artifact-service-host`; no
`wasmtime::*` types on its own surface.

```
./scripts/compose.sh
LIBONNXRUNTIME_NO_PKG_CONFIG=1 cargo run --release \
    -p inflect-component-wasmos-linked \
    --bin inflect-component-wasmos-linked -- \
    --component target/wasm32-wasip1/release/inflect.composed.wasm \
    --model-dir /path/to/inflect-tts/inference-nodejs/models/nano \
    --text "A small voice can still have something meaningful to say." \
    --seed 7 \
    --output /tmp/out.wav
```

The three sibling embedders (`detect-`, `embed-`,
`embed-e5-component-wasmos-linked`) follow the same shape against
`detect.composed.wasm` / `embed.composed.wasm` /
`embed-e5.composed.wasm`. See `docs/wasmos-integration-plan.md` for
the plan, and `crates/*-wasmos-linked/src/host/mod.rs` for the
per-workload wiring. Historical rationale for the composition
mechanics themselves lives in `docs/milestone-7-completion.md` §3.

The pre-Q3-revisit `-wasmos-host` embedders (which loaded
`*.partial.wasm` and satisfied `tegmentum:ai/inference` natively via
raw wasmtime) were retired in the Q3 dep-discipline revisit; the
partial-plug path went away with them.

### Common commands

```
# Build the component (regenerates crates/*/src/bindings.rs).
cargo component build --release -p inflect-component

# Component-side unit tests. Must run after `cargo component build`.
cargo test -p inflect-component --lib

# Native host + e2e tests (needs sibling model dir on disk).
LIBONNXRUNTIME_NO_PKG_CONFIG=1 cargo test -p inflect-component-host

# Build the WasmOS composed + partial artifacts.
./scripts/compose.sh

# Inspect the WasmOS provider-manifest resolver graph.
# (The bin lived in the retired inflect-component-wasmos-host; the
# equivalent under the -linked embedders is `wasmos-provider-manifest`
# invoked programmatically — no shipped CLI wrapper today.)

# Browser dev server.
cd web && npm run dev

# Inspect a component's world.
wasm-tools component wit target/wasm32-wasip1/release/inflect_component.wasm
```

The component's `.wasm` lands at
`target/wasm32-wasip1/release/inflect_component.wasm`. cargo-component
0.21 still emits wasip1 by default and wraps it into a component.
Bindings under `crates/*/src/bindings.rs` are generated on every
`cargo component build`; they're gitignored and the WIT under `wit/`
is the source of truth.

### Persistent warts

Four workarounds new contributors will hit. All are documented in the
completion docs, collected here so nobody re-discovers them.

**1. `cargo test` needs `cargo component build` first.** Any crate
that uses wit-bindgen exports fails plain `cargo test` with a
``no `phonemizer` in bindings``-style error until `cargo component
build` has regenerated `bindings.rs`. `cargo test` runs its own
bindings step that lags behind cargo-component's. Workaround: always
`cargo component build --release -p inflect-component` first. See
`docs/milestone-4-completion.md` §5.

**2. `LIBONNXRUNTIME_NO_PKG_CONFIG=1` for the ORT-linked crates.**
Any machine with Homebrew's `libonnxruntime.pc` installed will have
`ort-sys` prefer it over `ort`'s bundled binary, and dyld then trips on
a broken libprotobuf-lite ABI. Set `LIBONNXRUNTIME_NO_PKG_CONFIG=1` on
any `cargo run` / `cargo test` / `cargo build` invocation that touches
`inflect-component-host` or the `*-wasmos-linked` embedders — it
tells `ort-sys` to skip pkg-config entirely and use its bundled
download.
(Clearing `PKG_CONFIG_PATH=` and `PKG_CONFIG_LIBDIR=` together is the
older two-var form and still works; the single var is cleaner.) See
`docs/milestone-4-completion.md` §5.

**3. JSPI required for the browser demo.** The browser demo relies on
WebAssembly JavaScript Promise Integration so the wasm component can
await async host imports (`onnxruntime-web`'s `session.run()`,
`phonemizer#phonemize`, `fetch`). Chrome and Edge 137+ enable JSPI by
default; Firefox and Safari don't yet. `web/README.md` has the
browser-side details; `docs/milestone-6-completion.md` §4 lists the
alternatives.

**4. `phonemizer-provider-piper` needs wasi-sdk for the wasm build
path.** Its `build.rs` compiles `vendor/stubs.c` via wasi-sdk when
`TARGET` starts with `wasm32`, so `cargo component build`/`test` on
the wasm target needs `WASI_SDK_DIR` (or the default
`~/.local/wasi-sdk`) present. Plain `cargo test -p
phonemizer-provider-piper` on Darwin/Linux native now works — the
earlier link failure (undefined `_cabi_post_tegmentum:inflect/phonemizer`
on macOS) was fixed by gating `bindings::export!` on
`target_arch = "wasm32"` across the four component crates. CI now
installs wasi-sdk 33.0 via `.github/actions/install-wasi-sdk` on
every job that needs the wasm build path, so the workspace test set,
the wit-check job, and the wasm-build/compose gate all include
piper directly — no more `--exclude phonemizer-provider-piper`. See
`docs/milestone-7-completion.md` §6.

### CI

`.github/workflows/ci.yml` runs on every push to `main` and every PR.
Five jobs in parallel:

| Job | Strategy | Coverage |
| :- | :- | :- |
| `test` | 1 | `cargo test --workspace --release` on ubuntu-latest with `LIBONNXRUNTIME_NO_PKG_CONFIG=1` and wasi-sdk 33.0 available via `WASI_SDK_DIR`. Runs every pure-Rust unit test (~15 wav / audio / rng / phoneme / normalize / numbers / config / labels / postprocess / preprocess / session_cache bodies), the phonemizer-provider-piper terminator + sentence-break tests, and every integration test. The model-dependent e2es (`crates/inflect-component-host/tests/e2e*.rs`, `crates/{detect,embed,embed-e5,inflect}-component-wasmos-linked/tests/e2e.rs`) self-skip when their fixture paths (`INFLECT_TTS_ROOT`, `YOLOV8N_MODEL_DIR`, `NOMIC_MODEL_DIR`, the composed `.wasm` artifacts) aren't present — this job has none of them, so those bodies log `SKIP:` and pass. |
| `wit-check` | 1 | Runs `cargo component build` on all five wit-bindgen'd component crates (piper included after the wasi-sdk install lands), then asserts `git diff --exit-code -- wit/`. Catches any tooling that mutates the WIT surface (nothing should — `bindings.rs` is the generated artifact and it's gitignored). |
| `build-wasm` | 1 | `cargo component build --release` for all six components (`inflect-component`, `detect-component`, `inference-provider-ort`, `inference-provider-tvm`, `phonemizer-provider-piper`, `embed-component`). Verifies each emitted `.wasm` is in a plausible [4 KiB, 25 MiB] range, then runs `bash scripts/compose.sh` to exercise the `wac plug` recipes — that lands `inflect.composed.wasm`, `inflect.partial.wasm`, `inflect.composed.tvm.wasm`, `detect.composed.wasm`, `embed.composed.wasm` in `target/wasm32-wasip1/release/` and gates their sizes as well. Composition failures (WIT surface drift, unresolved imports) surface here rather than at runtime. |
| `browser-build` | 1 | `cd web && npm ci && npm run build:component && npm run build`. Exercises the jco async-mode transpile + Vite production build; a bad WIT change or a jco version mismatch surfaces here. Runtime testing needs JSPI and the ONNX models on disk, both out of CI scope. |
| `test-with-models` | 2 | Fetches Nomic embed + e5-small-v2 + a public YOLOv8n mirror via `scripts/fetch-ci-models.sh` (cached across runs via `actions/cache` keyed on the fetch-script hash), runs `scripts/compose.sh` to produce the composed `.wasm` artifacts, then runs the numerics-gate e2es in `embed-component-wasmos-linked` (cosine >= 0.9999 vs the committed reference embedding fixture, plus a second-run determinism check and the matryoshka truncation shape check), `embed-e5-component-wasmos-linked` (five M12 acceptance cases against the e5 reference fixture), and `detect-component-wasmos-linked` (five reference detections in `bus.jpg` matched within IoU >= 0.85 above the per-detection confidence floor). Fetch failures don't fail the job — the tests self-skip on missing files, so a transient HuggingFace outage downgrades a gate to "didn't run this build" rather than blocking the PR. Cold cache ~5-8 min (dominated by the 547 MiB Nomic ONNX transfer); warm cache ~2-3 min. |

Local mirror: `make ci` runs the four Strategy-1 jobs against the same
commands. `make test`, `make wit-check`, `make build-wasm`,
`make browser-build` run individually. The Strategy-2 job doesn't have
a Makefile entry — dev machines already have the models on disk under
`~/git/cognition-models/` and `~/git/inflect-tts/inference-nodejs/models/`,
so `make test` covers the same ground (and more, since it hits the
Inflect e2es too).

**What Strategy 2 covers vs. what's still gapped:**

The `test-with-models` job runs two of the four model-dependent
numerics gates that live in `crates/*/tests/e2e*.rs`:

- **Nomic embed cosine >= 0.9999** — covered. Fetches
  `nomic-ai/nomic-embed-text-v1.5` from HuggingFace.
- **e5-small-v2 embed cosine >= 0.9999** — covered. Fetches
  `intfloat/e5-small-v2` from HuggingFace.
- **YOLOv8n detect IoU >= 0.85** — covered. Fetches
  `cabelo/yolov8/yolov8n.onnx` (an ungated public mirror; the more
  discoverable `Xenova/yolov8n` and `onnx-community/yolov8n` mirrors
  now require accepting the Ultralytics license via a HuggingFace
  account, so an unauthenticated CI runner gets a 401).

Now also covered as a build-time gate (see `build-wasm` row above):

- **`phonemizer-provider-piper` wasm build + composed artifacts.**
  wasi-sdk 33.0 is installed by `.github/actions/install-wasi-sdk` on
  every job that needs the wasm build path, so piper's `build.rs`'s
  cc-rs invocation for `vendor/stubs.c` resolves cleanly.
  `scripts/compose.sh` then runs in `build-wasm` and produces the
  full set of composed artifacts (`inflect.composed.wasm`,
  `inflect.partial.wasm`, `inflect.composed.tvm.wasm`,
  `detect.composed.wasm`, `embed.composed.wasm`). This catches
  composition regressions (WIT surface drift, unresolved imports)
  independently of any runtime model.

Still gapped, gated behind local `make test` for now:

- **Inflect nano MD5 `65c75c8498be18675f140118953cb406`** and
  **micro MD5 `1c225e0e3c4cdd3566f57faf326ed367`**
  (`inflect-component-host/tests/e2e.rs` and
  `inflect-component-wasmos-linked/tests/e2e.rs`).
  The ONNX graphs are derived off-line from the PyTorch weights
  hosted at `owensong/Inflect-Nano-v2` / `owensong/Inflect-Micro-v2`
  via `inflect-tts/inference-nodejs/scripts/export_onnx.py`; there is
  no public `.onnx` URL. Running that export in CI would pull
  torch + huggingface_hub (~1 GB) and outstrip the gate's value.
  The composed `.wasm` prerequisites are produced by `build-wasm`
  above and now by `test-with-models`'s own compose step, so the
  Inflect wasmos-linked e2e is one artifact-fetch step away from
  running under Strategy 2; it still self-skips today because the
  ONNX files aren't reachable.
- **TVM tolerance-band e2es** — historically owned by the retired
  `inflect-component-wasmos-host/tests/e2e_tvm.rs` +
  `e2e_micro_tvm.rs`; no wasmos-linked equivalent is wired today
  (a TVM branch on the linked embedder is a follow-up). Independent
  of CI, the tune wall clock is ~18 min per model per target —
  too expensive for every-PR CI even were the tests in place — and
  the tuned bundle would need to be re-cut on every ORT/TVM version
  bump.

**Follow-up (strategy 3):** commit the exported Inflect ONNX pair to
a sibling `cognition-models` repo under git-LFS and fetch it from
this job by pinned commit SHA. That closes the nano/micro numerics
gate for CI. The composed-path prerequisites (piper wasm build +
`scripts/compose.sh` output) are already in place under `build-wasm`.

### Where docs live

Everything under `docs/`:

- [`architecture.md`](docs/architecture.md) — Parts I and II. The
  design docs. `§18` for the milestone plan, `§21` for the "expose the
  operation, encapsulate the model" principle, `§27–28` for the
  parallel inference-runtime workstream.
- `docs/milestone-N-plan.md` — planning doc for milestone N (where
  present). Written before execution.
- `docs/milestone-N-completion.md` — post-execution reconciliation for
  milestone N. What actually landed, gates met vs. deferred, warts.

Per-milestone shipping headline:

| # | What landed |
| :- | :- |
| 1 | Inventory of the JS reference; captured baseline MD5 + timings. |
| 2 | Decomposition of the pipeline into semantic vs. inference-provider stages. |
| 3 | `wit/speech.wit` — the `tegmentum:ai/speech` interface. |
| 4 | `inflect-component` end-to-end with an Inflect-specific onnx-shim; M5 host under vanilla wasmtime. |
| 5 | Replaced the shim with a generic `tegmentum:ai/inference` interface. |
| 6 | `web/` browser demo end-to-end (JSPI-required). |
| 7 | `wasmos-provider-manifest` + `wac plug` composition + WasmOS embedder. |
| 8 | JavaScript elimination pass — three documented exceptions. |
| 9 | Alternative provider (TVM/AOT) — gates 1–7 pass; native TVMFFI + `--tune` autotuning; the `--trials-per-task` dial that actually reaches 46× decoder speedup landed as a followup (see [`docs/milestone-9-completion.md`](docs/milestone-9-completion.md) §5 followup #4). |
| 9.7 | Inflect micro model — same seam, second Inflect model family. |
| 10 | Second semantic workload (`detect`, YOLOv8n) — third `tegmentum:ai/*` interface, zero WIT diff to `wit/inference.wit`. |
| 11 | Third semantic workload (`embed`, nomic-embed-text-v1.5 + `hf:tokenizers` Layer-2 provider). |
| 12 | Second implementation of the `tegmentum:ai/embed` seam — `crates/embed-e5-component/` backed by `intfloat/e5-small-v2` (384-dim, MIT). Same-seam-different-implementation discipline; WIT diff = 0 for `wit/embed.wit` and `wit/inference.wit`. See [`docs/milestone-12-completion.md`](docs/milestone-12-completion.md). |
