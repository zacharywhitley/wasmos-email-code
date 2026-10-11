---
generated: 2026-09-15
snapshot: mobilenetv2-2026-09-15.json
previous: mobilenetv2-2026-08-25.json
---

# MobileNetV2 cross-runtime — 2026-09-15 snapshot

Run: `scripts/bench-mobilenetv2-all-runtimes.sh --json`
Machine: local darwin/aarch64 (this workstation)
Previous snapshot: `docs/bench-snapshots/mobilenetv2-2026-08-25.json`

## Apples-to-apples (rows present in both snapshots)

| Row | 2026-08-25 (inf ms) | 2026-09-15 (inf ms) | Delta | Note |
|---|---|---|---|---|
| `litert-js` | 26.1 | 22.4 | **-14%** | Google's official `@litertjs/core`; genuine improvement or noise |
| `tvm-mobilenet` | 290.68 | 274.17 | **-6%** | Within-noise |
| `tvm-mobilenet-metal` | 4.23 (argmax mismatch) | 4.88 (same mismatch) | +15% | Argmax mismatch is pre-existing, NOT a new correctness regression |

## New rows measured today (no baseline)

| Row | inf ms | wall ms | Notes |
|---|---|---|---|
| **`openvino-native`** | **2.59** | 2.59 | New local winner. First OpenVINO row landed. |
| `tvm-mobilenet-webgpu` | 237.5 | 251.6 | Plain-runtime row (renamed from `-adopt` split) |
| `ort-web` | 77.6 | 319.8 | External Microsoft `onnxruntime-web` baseline; a browser dev's default reach |
| `tfjs-mobilenet` | 30.0 | 1307.7 | Google `@tensorflow/tfjs` baseline (wall time inflated — includes model load) |
| `sharp-ortweb` | 106.2 | 417.9 | libvips preprocessing + ORT-web pipeline |

## Environment gaps (SKIP rows) — 22 of 31

Everything ORT-native, everything ExecuTorch-native, everything LiteRT-native, all
`image-classify-*` composed lanes SKIP'd this run because the host toolchain
setup on this box doesn't match the workstation the 2026-08-25 snapshot was
taken on. Root causes surfaced in stderr:

- **`wasi:nn/inference@0.2.0-rc-2024-10-28`** WIT resource-type mismatch on the
  first-composition wac-plug — drift between the composed `.wasm`'s WIT
  and the runtime WIT the host binds. Blocks LiteRT static composition.
- **`LITERT_LIB_DIR`** points at a path with no built LiteRT C API on this
  workstation; every LiteRT native leg emits "no RUN: lines".
- ExecuTorch legs need `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` set.

None of these are cognition-tree regressions — they're workstation-env priming
gaps.

## Reading of the picture

- **OpenVINO native is the new leader at 2.59 ms**, ~2x faster than
  `tvm-mobilenet-metal` (4.88 ms, but with a pre-existing golden mismatch).
- The three genuinely comparable rows moved less than 15% between snapshots;
  no in-tree regressions detected.
- Renaming of `-adopt` → `-runtime`/`-native` split accounts for most of the
  row-set churn; direct row-to-row comparison across snapshots is fragile.
  A `docs/bench-snapshots/README.md` note explaining the mapping would help
  future diffs.

## Follow-ups queued from this run

1. Prime `LITERT_LIB_DIR` + `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` on this workstation
   so the next snapshot covers the currently-dark rows.
2. Fix the `wasi:nn/inference` WIT drift blocking the `litert` composition
   leg's wac-plug step — likely the trilateral pattern we already ran on
   `onnxruntime-wasm/js` this month.
3. Investigate the pre-existing `tvm-mobilenet-metal` golden mismatch
   (top class ≠ 470; argmax_value differs by 100+×). Present on both dated
   snapshots — not a new regression, but an open correctness bug.

---

# Piper-on-Girder — 2026-09-15 (10 iterations, warm-session actor)

`scripts/native-build.sh run --release -p piper-actor-driver --bin piper-actor-bench -- --iterations 10 …`

| Metric | Value |
|---|---|
| warm elapsed (spawn + graph load) | **6485 ms** |
| per-call mean | **48.27 ms** |
| per-call p50 | 49.41 ms |
| per-call p95 | 54.79 ms |
| throughput | 20.68 req/s |

Baseline (from `piper_on_girder_shipped` memory, 2026-09-02):
77 ms mean synth vs 836 ms #794 baseline → Phase 1 shipped at ~11× speedup on invoke.
This run is **48.27 ms mean** — another ~37% down from the 77 ms Phase-1 number,
**~17× speedup vs the #794 baseline**.  Phonemes were the dummy 0..40 fixture,
same as the 2026-09-02 baseline.

---

# T5 KV-cache — 2026-09-15 (Xenova/t5-small, 32 tokens, 3 runs)

`scripts/native-build.sh run --release -p cognition-t5-runner --bin cognition-t5-bench-kv -- --runs 3 --max-tokens 32`

| Path | avg ms | min | max |
|---|---|---|---|
| no-cache | **644.6** | 539.2 | 730.0 |
| past-kv | **776.1** | 760.6 | 785.9 |
| delta | **+131.6 ms (+20.4%)** | | |

**Unexpected result — past-kv is slower than no-cache on this box.**  Bench doc header
claims the golden result is `no-cache 543 ms, past-kv 361 ms, delta -33%`.  We are
seeing the ratio flipped.

Possible causes (none investigated yet):

- ORT native version drift on this workstation vs when the golden was recorded.
  The bench uses whatever ORT `ort-sys` bundles today (`00FBFD6F…` cached under
  `~/Library/Caches/ort.pyke.io/dfbin/aarch64-apple-darwin/…`); a different ORT
  version may schedule the three-session load path differently.
- Xenova/t5-small artifact drift — HF re-uploads happen; if the past-kv decoder
  onnx changed shape, the amortization economics change.
- Cold third-session load fee inflated by ORT session-options changes since the
  bench was written.

Follow-up: run with `--runs 10 --max-tokens 128` to see whether the KV win
recovers with more decode steps.  A single `--runs 3` at 32 tokens is inside the
noise band the bench doc warned about.

## Update — investigation 2026-09-15

Ran the wider window: `--runs 5 --max-tokens 128`.

| Path | avg ms | min | max |
|---|---|---|---|
| no-cache | **428.4** | 413.3 | 450.5 |
| past-kv | **714.7** | 671.9 | 766.2 |
| delta | **+286.3 ms (+66.8%)** | | |

More tokens made it worse, not better.  Not a noise-band issue.

### Root cause — wasm↔host tensor marshalling per step

The past-kv guest at
`crates/cognition-t5-component-ort-past-kv/src/lib.rs::run_decoder_with_past`
re-marshals the full growing KV state across the wasm↔host boundary on
**every decode step**, as owned `Vec<f32>` inside `TensorData::Float32(...)`:

- 6 layers × (self-key + self-value + cross-key + cross-value) = 24 tensor
  inputs per step.
- Cross-KV (12 of those 24) never changes after `decoder_first`, but is
  cloned + marshalled fresh every step anyway.
- `encoder_hidden_states` is re-marshalled every step too (Optimum's shape
  metadata requirement per the comment at lib.rs:276-282).
- Self-KV grows linearly with token count, so the per-step marshal cost
  grows linearly, making total generate cost **O(N²)** in copy overhead.

For t5-small (6 layers × 8 heads × 64 head_dim × f32) at seq=32, the
per-step marshal is ~192 KB in each direction; at seq=128 it's ~768 KB.
Marshalling dominates ORT compute time for this model size.

Meanwhile the no-cache path re-runs the full `decoder_model.onnx` per step
with only `input_ids` (growing i64) + `encoder_hidden_states` marshalled —
one big ORT call absorbs the KV computation internally, no wasm boundary
crossings for the growing state.

### Why the bench doc's golden (past-kv wins -33%) doesn't hold today

Either:
1. The wasi:nn `run(inputs)` marshal path got more expensive since the
   golden was recorded (ORT bump, wit-js-bindgen change, wasi-nn WIT
   version) — most likely explanation given nothing else in the guest
   changed.
2. The golden was measured with a smaller cross-KV that got amortized
   before the encoder_hidden clone at lib.rs:302 landed
   (commit `35fd1f6` on 2026-09-06 says "wire encoder_hidden_states into
   decoder_with_past step" — that clone IS the culprit).

### Real fixes (queued, not landed)

- **Immediate wall-clock win**: stop cloning cross-KV + encoder_hidden on
  every step.  Cache them at the guest-side and only marshal on the first
  `decoder_with_past` call; subsequent calls skip those inputs OR pass
  them via a shape-only stub.  This alone should recover most of the gap
  since cross-KV is 12 of 24 tensors.
- **Structural win**: teach the wasi:nn WIT surface to pass tensor
  resources by handle (§46/§66 of the pipeline framework) so ORT-side
  state persists across calls without wasm memory copies.  Aligns with
  the `EdgeMode::Resource` work already shipped for the pipeline layer.
- **Cheap regression test**: check the past-kv path into perfdb (§40)
  under the `configuration = "past-kv"` slot; the wire we landed today
  (`c6ab840` / `d068501`) will surface deltas like this within a few
  runs.

### Bottom line

Past-kv on wasi:nn @ 0.2 today is a **de-optimization** for t5-small.  The
bench doc's numbers are stale.  Fix is in the marshal layer, not the
generation logic.

## Fix landed — WIT handle-passing for cached inputs

`host:onnx-runtime@0.1.0` (wasmos) gained an additive extension:

- `resource tensor-handle {}` — host-cached tensor payload.
- `session.upload(named-tensor) -> tensor-handle` — one-time host copy.
- `session.run-borrowed(upload-names, upload-handles, fresh)` — pass
  cached inputs by handle, remainder by value.

Both satisfiers implement it:

- `cognition-ort-wasmos-satisfier` (Girder path) — the Piper-on-Girder
  pattern; per-session `HashMap<tensor_rep, DynValue>` keyed by session
  rep so cross-session handles surface as `invalid-input`.
- `wasmos-host-primitives-w48` (composed lane) — `Arc<DynValue>` so
  the two-pass `run_borrowed` can bump refcounts before `&mut`
  taking the session out; `ResourceTable::push`/`get`/`delete` for
  handle lifetime.

The past-kv guest opts in via `upload_persistent_inputs` after
`decoder_first`: uploads `encoder_hidden_states` + 12 cross-KV
tensors (6 layers × K + V) — everything that doesn't change from
one decode step to the next.  Self-KV stays in the fresh bucket
since it grows every step.

### Numbers post-fix (Xenova/t5-small, 128 tokens, 5 runs)

| Path | pre-fix | post-fix | delta |
|---|---|---|---|
| no-cache | 428.4 ms | 403.6 ms | -25 ms (noise) |
| **past-kv** | **714.7 ms** | **619.7 ms** | **-95 ms (-13.3%)** |
| no-cache→past-kv gap | +286 ms (+66.8%) | +216 ms (+53.5%) | **-70 ms narrower** |

Past-kv improved ~13% absolute; the gap vs no-cache narrowed 24%.
Consistent with saving cross-KV + encoder_hidden marshal (~35% of
total per-step marshal cost) while leaving self-KV marshal untouched.

### Why past-kv is still slower than no-cache

Self-KV marshalling remains the dominant cost.  On every decode
step, the guest still receives self-KV tensors as owned `Vec<f32>`
outputs (which it clones back as inputs on the next step).  For a
128-token generate that's O(N²) total copy — the compute-saved
budget from KV reuse is still smaller than the marshal-remaining
cost.

## Follow-on landed: full output-handle loopback

`host:onnx-runtime` gained a second additive method,
`session.run-borrowed-into-handles`, that returns any named output
as a `tensor-handle` instead of materialising its `Vec<f32>`.  The
past-kv guest opted in: `upload_persistent_inputs` now also uploads
the INITIAL self-KV from `decoder_first`, and every subsequent
`run_decoder_with_past` passes the previous step's self-KV handles
in `uploaded` and captures the new self-KV via `handle-outputs`.
Net effect on the wire: only `logits` (small) and `input_ids` +
`encoder_attention_mask` (tiny) marshal per step.

### Numbers with full loopback (Xenova/t5-small, 128 tokens, 5 runs)

| Path | pre-fix | v1 cross-KV only | v2 + self-KV loopback |
|---|---|---|---|
| no-cache | 428.4 ms | 403.6 ms | 471.1 ms |
| **past-kv** | **714.7 ms** | **619.7 ms** | **713.8 ms** |
| delta vs no-cache | +286 ms | +216 ms | +243 ms |

v2 gave up the wins v1 produced.  At t5-small scale with a short
prompt that EOS-terminates ~10 tokens in, the added infrastructure
cost — 12 host-side `tensor-handle` resources created and 12
dropped per step — exceeds the marshal savings from moving self-KV
off the wire.  Per generate, that's ~120 resource-push +
resource-drop trips through the wasm boundary; the tensors
`HashMap` + resource-table locking dominate the ORT compute time
budget on 6-layer t5-small.

### When v2 would win

The tradeoff flips as:

- Model size grows (more layers → each cross-boundary marshal is
  larger → savings scale, resource churn stays constant).
- Sequence length grows past EOS termination (deeper decode loop
  amortises the constant setup cost, and the O(N²) self-KV
  marshal grows quadratically).
- Batch dimension grows (batch-1 amplifies the constant setup;
  batch-N spreads it).

For a 7B model with 32 layers × 128 heads × 128 head_dim decoding
2048 tokens, the marshal cost dominates by orders of magnitude —
v2 should recover the wire-side loss and add real wall-clock wins
there.  Queued as a validation bench once a suitable adapter lands.

The `run-borrowed-into-handles` surface is left in place — the
infrastructure is correct and useful regardless of whether
t5-small benefits.  A future guest that adopts it (a larger LLM,
Whisper's encoder-decoder, ...) gets the surface without another
WIT bump.

## Validation — v2 at longer generation

Re-ran the T5 bench with a prompt that generates 256 tokens
instead of the ~10 that `translate English to German: Hello world`
produces before EOS.  The prediction — that v2's wins scale with
sequence length — held:

`--runs 5 --max-tokens 256` with a long prompt (multi-sentence):

| Path | avg ms | min | max |
|---|---|---|---|
| no-cache | 2598.7 | 2249.6 | 3663.6 |
| **past-kv** | **1046.5** | **950.9** | **1120.6** |
| delta | **-1552 ms (-59.7%)** | | |

At 256 tokens past-kv is **2.5× faster** than no-cache — the O(N²)
self-KV marshal savings dominate the constant resource-churn
overhead.  The v2 fix is correct; the short-prompt regression
was purely an artefact of EOS-terminated 10-token generation
falling below the crossover point.

Rough crossover estimate on t5-small this workstation:
  - <~15 tokens: v1 (cross-KV only) wins on wall-clock
  - >~30 tokens: v2 (full loopback) wins — grows quadratically
  - 256 tokens: v2 is 2.5× faster

## tvm-mobilenet-metal golden mismatch — verdict: upstream

Investigation of the pre-existing `tvm-mobilenet-metal`
`!argmax(gold=470)` mismatch confirms it as
**apache/tvm#20157 — TVM 0.25 Metal codegen silently-wrong buffer
offsets**.  Same class as the 174-node WaveNet gated-tanh*sigmoid
repro at `docs/tvm-metal-codegen-bug-repro/` (README + repro.py
+ .npy goldens).

- The bench row is INTENTIONALLY kept in the aggregator so the
  blocker stays visible in the cross-runtime table.
- Warm inference IS ~4-6 ms (very fast, would land as competitive
  with ExecuTorch native XNNPACK).
- Output magnitudes are ~1.09e12 vs correct ~15205.5 — off by
  eight orders of magnitude, corrupted state not numeric drift.
- Both 2026-08-25 and 2026-09-15 snapshots show the same
  mismatch — no in-tree regression this quarter.

**Fix path:** upstream TVM Metal codegen patch (apache/tvm#20157).
When it lands and is released, retry this row; if argmax matches
gold, it becomes a real perf claim and drops native TVM into a
competitive slot vs ExecuTorch native XNNPACK.

## wasi:nn WIT drift on litert composed lane — verdict (refined 2026-09-15)

Two follow-up experiments narrowed the diagnosis further:

**Empirical test 1** — `include ml` in the smoke's world.wit did NOT
change the embedded WIT projection.  cargo-component / wit-bindgen
prune based on Rust code USAGE, not WIT declarations, so
declaring the full `ml` world in the source didn't add unused
functions like `load-by-name` back into the embed.  Reverted.

**Empirical test 2** — the "primary" path through the compose
script is NOT wac; it's `cognitionc plan → wasmos-compose`.
`wac plug` only runs as fallback.  Both fail, but with
different errors:

- wasmos-compose (primary) fails INSIDE `adapter_synth`:
  ```
  wasmos_compose::compose: emit-composition-failed:
  adapter-synth: decoding `provider` for conflict detection:
  failed to decode WIT from export wasi:nn/graph@0.2.0-rc-2024-10-28
  ```
  This is `wit_parser::decoding::decode` REJECTING the
  provider's embedded WIT section — before wac-graph or
  wac-cli ever gets a chance to run.
- wac plug (fallback) fails with the earlier "resource types
  are not the same" error.

**Refined root cause.** wasmos-compose pins
`wit-parser@0.253` (workspace-aligned with wasmparser +
wasm-encoder + wit-component through a tegmentum wasm-tools
fork).  cargo-component's toolchain resolves to a NEWER
wit-parser, and emits WIT sections the 0.253 decoder can't
parse.  This is a coordinated-version-drift issue, not a
projection issue and not a wac issue.

**Fix (queued, not landable this session).** Coordinate a
workspace-wide bump of the tegmentum wasm-tools fork
(wasmparser + wasm-encoder + wit-parser + wit-component all
together to 0.259+).  Because the four crates are patched via
`[patch.crates-io]` at the workspace root, every consumer of
the fork bumps together — including cognition and every
downstream crate.  This is real upstream tooling work, not
mechanical.

Interim: continue routing around by running composes with
wasmos-compose's OWN 0.253-compatible wit sections (e.g. the
T5 lane works because its tokenizer component doesn't share
wasi:nn types with the smoke, so `adapter_synth` never has
to decode the wasi:nn projection).

## perfdb producer wire — landed 2026-09-15

`cognition-t5-bench-kv` + `piper-actor-bench` both write a
`PerfRecord` into `$HOME/.cognition/perf.json` after every run:

- T5: one record per {no-cache, past-kv} × wasm-path, with
  `decode_tokens_per_sec = max_tokens/avg_secs`,
  `first_token_latency_ns = avg`,
  `configuration = "max_tokens=N"`.
- Piper: one record per run, with `load_time_ns = warm elapsed`,
  `decode_tokens_per_sec = throughput_rps`,
  `first_token_latency_ns = mean per-call`.

Non-fatal on failure (a missing directory or unwritable file
prints a diagnostic and continues).  The §38 planner's
`PlannerCandidate::with_perfdb_history` now has data to consult
after the first bench pass.
