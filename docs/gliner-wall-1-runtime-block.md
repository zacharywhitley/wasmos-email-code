# Wall-1: gliner-adopt runtime-guest trap on `inf::load`

**Date opened:** 2026-08-14
**Status as of 2026-08-23:** GREEN END-TO-END in both Node and browser using `onnx-community/gliner_medium-v2.1`'s `model_q4.onnx` (~495 MB, 4-bit weights, fp32 I/O) via the **adopt-sentinel bypass** — the guest→JS `session.load(bytes)` now moves ~33 bytes instead of the model payload, so wasm-cm's memfull cap (Node ~850 MB, browser ~lower) is out of the picture entirely. See "Wall-5 update" for the Rust-side pipeline landing, "Wall-6 update" for the browser-specific size cap that forced the Q4 pivot, and "Wall-7 update" for the sentinel bypass itself. Wall-5a (`list<u8>` marshal corruption inside variant arms) and the deferred `load-by-name` WIT variant remain filed as follow-ups; the multitask 1.37 GB model is no longer blocked by the marshal cap (sentinel bypass applies) but still needs a checkpoint retarget since its token-BIO decoder is a separate code path.

## Update 2026-09-06 — native wasmtime path unblocked

`crates/cognition-gliner-runner/` (native wasmtime 48 runner, sibling of cognition-vit-runner + cognition-t5-runner) instantiates `gliner.composed.wasm` cleanly through the retrofit stack (`gliner_component` + `stringcheese-tokenizer-component-hf-source` + `inference_provider_ort`).  The `inf::load` trap Wall-1 diagnosed in the browser wasm-cm adopt path does NOT reproduce here — same composition topology, same guest wasm, same ORT satisfier, and load walks the WASI-preopen'd `/models/gliner_medium-v2.1/model.onnx` cleanly.

**Two independent factors likely contributed** (not fully bisected — the native path just works):

1. **`wasmos-runtime` `host_resource_types` version-key fix** (`~/git/wasmos/3677d7f4`, 2026-09-06): `wire_host_imports` now keys the resource-type map under both the versioned and version-stripped interface names, so the `T::INTERFACE` lookup in `HostResourceType`-derive-based satisfiers finds the discriminant.  This closed the same "no resource type registered" trap that had been hitting the embed / embed-e5 `-wasmos-linked` embedders.

2. **Composed guest surface simplification post-retrofit**: `gliner.composed.wasm` now imports only `host:onnx-runtime` + `wasi:*` (no residual `hf:tokenizers` type-only import), so wasm-cm has fewer canon-lower trampolines to satisfy and one fewer place for a marshal drift to originate.

The native path exercises the same composition topology the browser adopt path was tripping on; the browser-side trap Wall-1 originally described may or may not still reproduce against the current stack.  Retest against the browser adopt path is the next step in verifying whether Wall-1 is fully retired or only partially.

**Build-side re-verification 2026-09-06:** `web/scripts/build-gliner-runtime.mjs` runs clean end-to-end against the retrofit stack (composed gliner_component + stringcheese-tokenizer-component-hf-source + inference_provider_ort + wasi_stack), produces `web/public/runtime/gliner.runtime.wasm` (~3.1 MB) with outer imports `host:onnx-runtime` + `wasip2:host/primitives` + a handful of `wasi:cli/terminal-*` (which is the same shape embed / embed-e5 adopt artefacts carry today).

**Runtime re-verification 2026-09-06 (Node adopt path):** `node --test web/test/gliner-adopt.test.mjs` runs to completion.  Wall-1's original `inf::load` trap DOES NOT reproduce — the composed guest instantiates cleanly, session.load succeeds, predict_entities returns.  The retrofit stack (composed guest + wasmos-runtime session-load fix + retrofit-side sync) has closed the original trap in the Node-hosted adopt path.

## Update 2026-09-08 — Node adopt path at full parity; Chrome retest reduced to a click-through

Post the stringcheese Viterbi-precise offset landing (stringcheese `91b3c62`, closing the specials-present `Encoding::offsets = Vec::new()` gap that the pack-side proportional-whitespace synthesizer had been backfilling), the Node adopt test at `web/test/gliner-adopt.test.mjs` now asserts the full 4-span Python-reference parity (exact `(start, end, label)` triples + score above threshold + score ≤ 1.0) and PASSES.  The earlier "3 spans with zeroed ranges + one repeated label" symptom is retired.

**Composed artifact staged 2026-09-08:** `web/public/runtime/gliner.runtime.wasm` (3.13 MB, wac-plugged from `gliner_component.wasm` + `stringcheese_tokenizer_component_hf_source.wasm` @ `91b3c62` + `inference_provider_ort.wasm` + `wasi_stack.wasm`). Outer imports: `host:onnx-runtime`, `wasip2:host/primitives`, and the five `wasi:cli/terminal-*` seams — same shape as embed / embed-e5.

Panel-side Chrome 137+ JSPI retest is the last leg. Given the Node adopt path (same wasm bundle, same JS wire) is at hard parity, the Chrome retest is now `open http://localhost:5173/runtime/gliner.runtime.wasm` + click-through smoke, not a debugging session. Flip this doc to CLOSED after that lands.

The upstream stringcheese `impl Tokenizer for UnigramTokenizer` offset gap is CLOSED — see [[stringcheese_unigram_offsets_gap]] for the timeline and root cause (`impl Tokenizer`'s specials-present slow path was returning empty offsets, forcing the pack-side proportional-whitespace synthesizer to fill them in).

## What works

- `crates/gliner-component/` builds cleanly, produces `gliner_component.wasm` (~199 KB).
- 22/22 pure-Rust unit tests green (`cargo test -p gliner-component --lib`) — prompt construction + TokenDecoder BIO span decode ported verbatim from `gliner/decoding/decoder.py::TokenDecoder`.
- The composition `web/scripts/build-gliner-runtime.mjs` produces `gliner.runtime.wasm` (~4.3 MB) with the same 7 outer imports as `embed.runtime.wasm` (byte-for-byte structural match).
- Panel loads, model bytes upload cleanly, OPFS caching works. Panel-side JS wiring is a structural mirror of `web/src/runtime/embed-common.js`.
- Reference fixture generated from the canonical `gliner` Python package: 4 correct spans on `"Bill Gates founded Microsoft in Albuquerque in 1975."` with labels `["person", "organization", "location", "date"]`.
- Fetch + INT8 quantize pipeline produces `~/git/cognition-models/gliner-multitask-v1.0/onnx/model_quantized.onnx` (1.37 GB) — verified via `onnxruntime.InferenceSession`.
- Zero-arg export (`ping`), embed-shape probe, and various narrowing probes ALL work over the composed pipeline.

## What doesn't work

Calling `predict-entities` from the panel traps with:

```
wasmcm canon-lower trampoline (memfull): lift_params_via_plan:
  Engine(Invalid("unreachable"))

--- wasm stack (deep frame) ---
inference_provider_ort.wasm::tegmentum::ai::inference::Guest::load
  → std::fs::read
  → File::open
  → __wasilibc_nocwd_openat_nomode
  → __wasi_fd_fdstat_get
  → wit-component:shim.adapt-wasi_snapshot_preview1-fd_fdstat_get
  → wasi_snapshot_preview1::State::descriptors
  → wasi_snapshot_preview1::macros::unreachable  ← TRAP
```

The trap fires deep inside `inference_provider_ort.wasm`'s std-fs read path, in the wasi-preview1-adapter's `State::descriptors()` defensive `unreachable!()`. Same composition that embed uses successfully.

## Diagnostic matrix — 2026-08-14/15

Systematic isolation of the trigger, all against the same composed `gliner.runtime.wasm` + `wasmcm_runtime_guest.wasm` (`sha 7fe56061…`, wasm-cm ref `eaee02f`):

| # | Signature | Impl | Result |
|---|---|---|---|
| 1 | `ping() -> string` | trivial `format!` | ✅ |
| 2 | `predict-entities-embed-shape(text: string, task: variant, target-dim: option<u32>) -> string` | trivial `format!` | ✅ |
| 3 | `diag-result-string-err(text: string) -> result<string, string>` | trivial `format!` | ✅ |
| 4 | `diag-result-unit-ok(text: string) -> result<_, string>` | trivial | ✅ |
| 5 | `diag-noparam-result() -> result<string, ner-error>` | trivial | ✅ |
| 6 | `predict-entities(request-json: string) -> string` | short-circuits on `"trivial:"` prefix, otherwise runs pipeline | ✅ (short-circuit path); ❌ (real pipeline) |
| 7 | `predict-entities(request-json: string, hint: variant, max-spans: option<u32>) -> result<list<f32>, string>` | ABSOLUTE MINIMAL: just `inf::load(MODEL_NAME); Ok(vec![])` | ❌ |

Test #7 is the smoking gun: the ONLY host-call the guest makes is `inf::load(MODEL_NAME)`, and the trap fires anyway. Embed's `Guest::embed` calls the exact same `inf::load` on the exact same inference_provider_ort binary and succeeds.

## What was ruled out

- **WIT surface shape** — probes #1-#5 exercise every relevant permutation of memfull-string params, variants, options, result types. Every shape works when the impl is trivial.
- **The `result<string, ner-error>` combo** — probe #6 with trivial short-circuit works; the real trap is downstream.
- **`serde_json` inclusion** — probe #7 removes serde entirely; trap persists.
- **Rust unit tests** — 22/22 green; prompt.rs + decode.rs are correct in isolation.
- **Composition structure** — `wasm-tools component wit gliner.runtime.wasm` matches `embed.runtime.wasm` byte-for-byte at the outer import/export level; same 7 imports, same wasi_stack, same `inference_provider_ort.wasm` (Aug 10, unchanged).
- **JS-side plumbing** — `gliner-common.js` is a structural mirror of `embed-common.js`; diff shows only comment differences and function/parameter renames.
- **Runtime-guest regression** — embed panel verified working today with the deployed runtime-guest (cosine 1.000000 vs reference fixture).

## What's still open

The trap is triggered by `inference_provider_ort.wasm`'s `std::fs::read` call reaching the wasi-p2-adapter's `descriptors()` init, and hitting `unreachable!()` inside that init. Same code path succeeds inside `embed.runtime.wasm`. The difference must be in the state the runtime-guest presents to `inference_provider_ort.wasm` when composed with `gliner_component.wasm` vs when composed with `embed_component.wasm`.

Candidates for the root cause (all speculative):

1. **World-name-derived wiring drift.** cargo-component generates wac connections keyed by WIT world/interface names. `gliner-ner`/`ner` vs `embedder`/`embed` might produce subtly different wac plug outputs that leave the wasi adapter's preopen enumeration in a different state.
2. **Adapter descriptor-table sizing.** cargo-component's wasi-preview1-adapter has fixed table sizes. Something about `gliner_component`'s memory layout might shift descriptor allocation onto a bad slot.
3. **wasm-cm memfull dispatch bug specific to a not-yet-covered plan shape.** The R4 memfull plan (`try_build_memfull_with_local`) may incorrectly accept a plan-shape it can't actually execute for this specific set of concurrent instances; this fires under gliner's exact composition and not under embed's.

## What to try next (options)

- **Rename WIT world** (fastest to test) — rename `gliner-ner` → `gliner-embedder` in `wit/world.wit`, rebuild. If trap changes, world name matters.
- **Test with a simpler model bundle** — upload a small ONNX (e.g. reuse the nomic bundle) into gliner. Rules out size-triggered adapter behavior.
- **Instrument the primitives router** — add per-call logging to `web/src/runtime/gliner-common.js`'s primitives router entries, diff the call sequence between an embed run and a gliner run to find divergence.
- **Pin an older runtime-guest** — the zero-copy fix from this session shipped `sha d23002a90c79…`; try reverting the currently-deployed `sha 7fe5606…` back to that pin.
- **Move to ExecuTorch adopt-webgpu** — the v2 path called out in the plan doc. The wasm-cm plan gets exercised by `inference_provider_executorch` instead; different trap surface.
- **Deep-dive wasm-cm side** — instrument `wasmcm-runtime-guest`'s memfull trampoline mint site to log every plan build + dispatch on this composition. Investigation likely takes hours-to-days.

## Wall-4 update (2026-08-15 evening) — ROOT CAUSED

After the wasm-cm cc152c0 merge landed on cognition (runtime-guest
sha `29897f1a1c09…`), the original wasi-adapter `descriptors()`
trap is GONE. The guest now successfully opens the model file and
reads the full ~1.37 GB in 1 MB chunks through the primitives
router. The trap has MOVED to the very next step: the
guest→host `session.load(bytes)` callback that carries a `list<u8>`
argument (the just-read model bytes) fails at the memfull lift.

### Reproducing in Node

`web/scripts/smoke-gliner.mjs` (this session) runs the whole pipeline
under Node without a browser tab. `SMOKE_SKIP_WARMUP=1` bypasses the
ORT pre-warm so the wasm boundary is reached even with garbage
onnxBytes; `SIZE_MB=N` truncates the "onnx" to N MB. Combined they
let a binary search of the size threshold in ~seconds per iteration.

### Size-threshold binary search

Executed against runtime-guest `29897f1a1c09…` (cc152c0), gliner.runtime.wasm
built same day:

| SIZE_MB | Result |
|---:|---|
| 100 | ✅ passes memfull lift (fingerprint-mismatch as expected) |
| 500 | ✅ passes memfull lift |
| 750 | ✅ passes memfull lift |
| 800 | ✅ passes memfull lift |
| 850 | ✅ passes memfull lift |
| 900 | ❌ `Engine(Invalid("offset is out of bounds"))` |
| 1000 | ❌ same |
| 1200 | ❌ same |
| 1370 (real) | ❌ `Engine(Invalid("unreachable"))` — different trap; likely a memory-grow failure |

**Threshold: 850 MB works, 900 MB fails.** Precise limit somewhere
between them; likely tied to signed-i32 pointer arithmetic near the
2 GB boundary in `wasmtime::Memory::read`, or a size cap on
`engine.memory_read` payloads.

### The mechanics

For a guest→host callback with a `list<u8>` argument, the runtime-guest
must LIFT the args from the wasm-flat wire `(ptr: i32, count: i32)`
into a `ComponentValue::Bytes(Vec<u8>)`. That lift calls
`engine.memory_read(guest_memory, ptr, count)`, which pulls `count`
bytes back into JS from the guest's linear memory.

At count > ~870 MB, the wasmtime side traps. Not on the guest — on
the host. The trap surfaces to the guest as
`Engine(Invalid("offset is out of bounds"))` and the memfull
trampoline reports it via the "canon-lower trampoline (memfull):
lift_params_via_plan" error format we've been seeing all week.

### What works today

`nomic-embed-text-v1.5` model is ~500 MB — well below the threshold.
The Embed panel proves the size limit isn't a wasm-cm regression;
it's always been there for large payloads. GLiNER-multitask-v1.0 at
1.37 GB INT8 is the first workload to actually cross it.

### Options for the gliner panel to work

1. **Switch to a smaller GLiNER checkpoint** (Recommended).
   `urchade/gliner_medium-v2.1` (~150 MB ONNX) or
   `urchade/gliner_small-v2.1` (~50 MB) both work TODAY without
   any changes — zero-op fix, just re-fetch and re-quantize.
   Loses `knowledgator/gliner-multitask-v1.0`'s multitask coverage
   (classification, QA, summarization) but retains the core NER
   surface. Pipeline stays intact.
2. **More aggressive quantization of gliner-multitask-v1.0**.
   Static INT8 with a calibration dataset, or INT4 via
   `onnxruntime.quantization` — might bring 1.37 GB under 850 MB.
   Uncertain (INT4 support in onnxruntime-web is limited).
3. **Chunked / streaming `session.load`**. Change
   `inference-provider-ort` to pass model bytes to the ORT session
   incrementally through a shared handle rather than a single
   `list<u8>` argument. Requires ORT changes on the JS side and
   an ADR-worthy WIT surface addition. Multi-day project.
4. **Fix wasm-cm's `engine.memory_read` to handle GB-scale reads**.
   Investigate wasmtime's `Memory::read` limit and either raise it
   (if it's an internal cap) or paginate the read on the runtime-
   guest side (if it's a signed-arithmetic issue). Substantial
   wasm-cm engineering.

### Deferred work

- **Panel-side option 1** is the fastest path to a working gliner
  demo. Add the smaller-model bundle as a second option in the
  panel (dropdown selector) or replace the default.
- **wasm-cm follow-up option 4** unblocks the multitask model
  (and any future >850 MB adoptions like a full-precision Whisper
  export, larger e5, etc.).
- **Executorch-adopt-webgpu** (mentioned in earlier options) is
  still a valid parallel track; its memory-transfer mechanism is
  different and may not hit this limit.

## Ownership + hand-off

Everything in `crates/gliner-component/` (Rust) and `wit/ner.wit` + `wit/world.wit` (WIT) is production-quality scaffolding awaiting runtime resolution. Panel + composition build are in place. Reference fixture (`crates/gliner-component/tests/fixtures/reference_gliner.json`) is the ground truth for regression once the pipeline runs.

The user's stated preference (2026-08-15) after the diagnostic matrix converged: commit progress + write this doc + hand off. Next session can pick any of the "What to try next" options with fresh context.

## Wall-5 update (2026-08-15 late-evening) — GREEN END-TO-END

Pivoted to option 1 (smaller model) — `urchade/gliner_medium-v2.1`,
which is a **span-classifier** architecture (`UniEncoderSpanGLiNER`)
instead of multitask's token-BIO (`UniEncoderTokenGLiNER`). Working
against the FP32 `model.onnx` (782 MB) under the 850 MB threshold via
`web/scripts/smoke-gliner.mjs`, Node smoke passes end-to-end:

```
=== spans (4) ===
    0-10   person        0.9929  "Bill Gates"
   19-28   organization  0.9680  "Microsoft"
   32-43   location      0.9718  "Albuquerque"
   47-51   date          0.9671  "1975"
```

Confidence deltas vs Python reference are < 0.001 across all four
spans — the pipeline is numerically consistent with the pytorch
baseline.

### What this required

1. **New Rust word splitter** (`crates/gliner-component/src/words.rs`)
   porting GLiNER's `WhitespaceTokenSplitter` regex `\w+(?:[-_]\w+)*|\S`.
   Span-classifier logits are indexed in WORD space, not subword-token
   space; we needed our own word list to build `words_mask`, `span_idx`,
   and to map word indices back to char offsets.
2. **Rewritten span-classifier input assembly** in `wasm.rs`:
   - `words_mask`: 0 for label-block subwords, 1..N for first subword of
     each text word, 0 for continuation subwords (1-indexed word number,
     NOT boolean). Anchors on `off.end - 1` because the DeBERTa SPM
     pre-tokenizer emits subword offsets that INCLUDE the leading space,
     so `off.start` for `▁Gates` points at the space, not the `G`.
   - `text_lengths`: sends WORD COUNT (not subword-token count) as a
     `[1, 1]` int64 tensor.
   - `span_idx`: enumerates `for start in 0..num_words: for offset in 0..max_width: (start, start+offset)`
     in WORD space with INCLUSIVE end word indices. `num_spans = num_words * max_width`.
   - `span_mask`: `end < num_words`. See wall note below on the wire
     encoding wart.
3. **New Rust decoder** `decode_span_classifier_words()` — consumes
   `[batch, num_words, max_span_width, num_classes]` logits directly
   (batch = 1), maps `(word_start, word_end_inclusive)` to char offsets
   via the words list, applies sigmoid + threshold + greedy-NMS in
   WORD space. 27/27 unit tests green (`cargo test -p gliner-component --lib`).
4. **Wall 5a — `list<u8>` marshal corruption** (persistent across the
   whole session; verified today). The wasm-cm marshal path silently
   zeros the payload of `tensor-data::uint8(list<u8>)` between guest
   and JS host. Reproduced with a per-tensor `[wit->ort]` diag:
   `span_mask` sent by the guest as `[1,1,1,...,0,0,0]` arrives on the
   JS side as `[0,0,0,...,0]`. Worked around by encoding `span_mask` as
   `int64` in the guest and coercing to a `bool` ORT tensor at the
   JS-side name-keyed `witTensorToOrtTensor` (see
   `web/src/runtime/onnx-runtime-impl.js`). Uint8-payload wall is filed
   for a proper wasm-cm marshal-plan fix — any future `list<u8>`
   tensor input hits it too; see the comment above the `uint8` arm.
5. **Wall 5b — INT8 quantized ONNX is broken**. The `gliner` package's
   `export_to_onnx(quantize=True)` produces a `model_quantized.onnx`
   whose logits collapse to a narrow bias range regardless of input.
   Verified via `onnxruntime-python`: the same inputs that produce
   `sig=0.993` on `model.onnx` produce `sig=0.115` on the quantized
   variant. Not a wasm-cm problem — the ONNX file itself is broken.
   Smoke script now prefers `model.onnx` when present.

### JS-side ORT change

`web/src/runtime/onnx-runtime-impl.js:witTensorToOrtTensor` grew a
name-keyed `int64 → bool` coercion for `span_mask`. This is the
minimal-blast-radius fix; future bool inputs can share it (extend the
name list or add an ORT-session-input-metadata-driven type coercion).

### Follow-ups (unblocked)

- Panel — swap the `EmbedRuntimePanel`-mirror to import
  `getGlinerService` from `./runtime/gliner.js` and light up the tab in
  App.jsx. The service now returns real spans matching the reference
  fixture.
- Reference fixture regen — score deltas are minor (< 0.001) but the
  panel comparison will show diff-vs-fixture; regenerate via
  `crates/gliner-component/scripts/compute_gliner_reference.py`
  against `urchade/gliner_medium-v2.1` if we're pivoting the default.
- wasm-cm `list<u8>` marshal fix — real fix in `wasmcm-runtime-guest`'s
  memfull lift-plan. Until then, the workaround stands.
- Bigger models — `gliner-multitask-v1.0` still hits the 850 MB
  memory_read cap (Wall-4). Path forward remains options 2/3/4 from
  the Wall-4 section.

## Wall-6 update (2026-08-15 night) — BROWSER WALL, Q4 PIVOT

The 782 MB FP32 model that ships green in Node fails in the browser
with `Engine(Invalid("unreachable"))` at the memfull lift for
`session.load(bytes)` — same trap signature as the 1.37 GB multitask
model hitting Wall-4 in Node. The browser's V8 imposes tighter caps
on wasm linear memory / `Memory.read` than Node's wasmtime does, and
the runtime-guest's memfull scratch region needed to hold the lifted
`list<u8>` grows past that ceiling somewhere between 495 MB and
782 MB.

### The onnx-community variant sweep

`onnx-community/gliner_medium-v2.1` re-exports the urchade weights in
7 formats. Tested against `onnxruntime-web` (the wasm build the panel
uses, NOT native Python `onnxruntime`) with the exact-same tensor
inputs captured from a passing Python `predict_entities` run:

| variant | size | onnxruntime-web load | logits | verdict |
|---|---:|---|---|---|
| `model.onnx` (FP32) | 782 MB | ✅ | ✅ sig 0.99 | ❌ over browser wall |
| `model_fp16.onnx` | 374 MB | ❌ SimplifiedLayerNormFusion graph-rewrite bug | — | ❌ won't load |
| `model_q4f16.onnx` | 271 MB | ❌ same as fp16 (Q4F16 has FP16 activations) | — | ❌ won't load |
| `model_q4.onnx` | 495 MB | ✅ | ✅ sig 0.94-0.99 | ✅ **shipped** |
| `model_bnb4.onnx` | 495 MB | ✅ | ✅ sig 0.94-0.99 | ✅ fallback |
| `model_int8.onnx` | 244 MB | ✅ | ❌ bias-only (top sig ~0.07) | ❌ broken quantization |
| `model_uint8.onnx` | 244 MB | ✅ | ❌ bias-only (top sig ~0.12) | ❌ broken quantization |
| `model_quantized.onnx` | 244 MB | ✅ | ❌ bias-only | ❌ broken quantization |

`model_q4.onnx` (4-bit weights, fp32 activations, fp32 I/O) is the
smallest variant that both loads under `onnxruntime-web` AND produces
correct logits.

### One JS-side edit was needed

`model_q4.onnx` exposes several debug outputs beyond `logits`:
`prompts_embedding` (float), `5715` (int64), `onnx::Shape_6029`
(float), `onnx::Cast_5857` (**bool**). Our decoder only reads
`logits`, but `SessionInstance.run()` translates every output tensor
via `ortTensorToWitTensor()` — which previously rejected `bool`
outputs with `ORT output dtype ${type} not wired`. Added a `case
'bool':` arm that surfaces bool outputs as uint8 (0/1). Filed
alongside the existing `span_mask` uint8→bool coercion on the input
side (both live in `web/src/runtime/onnx-runtime-impl.js`).

### Panel pivot

- `HF_MODEL_URL` in `GlinerRuntimePanel.jsx` now points at
  `onnx-community/gliner_medium-v2.1/onnx/model_q4.onnx`.
- `HF_TOKENIZER_URL` moved to the top-level `tokenizer.json` on the
  same repo (the `onnx/tokenizer.json` path is 404 there).
- The one-time HF download is now ~495 MB (down from 782 MB). Cached
  to OPFS for subsequent visits, unchanged.

### Deferred

- **Precise browser threshold**. Wall-4 measured Node's cap at
  850 MB. Browser's is somewhere between 495 MB and 782 MB — narrow
  it via SIZE_MB-style truncation in a browser-based smoke and
  document. Same underlying `Memory.read` limit; different absolute
  number.
- **Multitask model** (1.37 GB INT8) still requires either INT4
  quantization dropping it under 495 MB, or the wasm-cm memory_read
  fix. Path forward unchanged from Wall-4.
- **FP16 graph-rewrite bug** in `onnxruntime-web`. Filing upstream
  would help all HF FP16 exports. Not on our critical path.

## Wall-7 update — SENTINEL BYPASS (browser green)

Even the Q4 model's 495 MB payload trapped the browser at the memfull
lift for `session.load(bytes)`. Node's wasmtime tolerated it; browser
V8 didn't. Rather than chase a still-smaller variant that both loads
under `onnxruntime-web` AND produces correct logits (which we've now
exhausted for onnx-community/gliner_medium-v2.1), bypass the lift
entirely.

### Root observation

The reason the guest calls `session.load(bytes)` is to obtain a
session handle. The JS side already has that handle — `warmupSession`
built it from the real onnx bytes at `provideModelBytes` time and
cached it under `contentFingerprint(onnxBytes)`. What actually has to
travel across the wasm-cm boundary is just enough for the guest's
lookup argument to match a key in that cache. It doesn't have to BE
the model bytes.

### The bypass

Two new pieces in `web/src/runtime/onnx-runtime-impl.js`:

- `makeAdoptSentinel(name) -> Uint8Array` (~33 bytes for
  `gliner_medium-v2.1`). Deterministic
  `\0WASMCM-ADOPT\0<name>\0` marker; same name → same bytes → same
  fingerprint at cache-write and cache-lookup time.
- `warmupSessionWithAdoptAlias(name, onnxBytes) -> Uint8Array`
  (sentinel). Warms the real session from `onnxBytes` and ALIASES
  the resulting session under the sentinel's content-fingerprint
  too, then returns the sentinel bytes for the caller to mount in
  its WASI FS provider.

`web/src/runtime/gliner-common.js`'s `configure()` now mounts the
sentinel (not the real 495 MB) as `model.onnx` through
`createInMemoryModelFsProvider`. `inference-provider-ort` passes
file bytes opaquely to `session.load` (no ONNX validation between
our FS provider and JS `session.load()`), so the sentinel travels
through the guest untouched; the guest→JS lift is now ~33 bytes
instead of 495 MB.

### Verified

Node smoke: 4/4 spans, same scores as before, 0.6s wall time (down
from 3.3s — the WASI chunk-read + lift no longer moves 495 MB).

Browser: `session.load(bytes)` fires with `bytes.len=33`, session
lookup hits, correct span-classifier inputs (`input_ids`,
`attention_mask`, `words_mask`, `text_lengths`, `span_idx`,
`span_mask`). No memfull trap.

### Paired safeguard — auto-heal + size guard

Failure mode observed during rollout: the panel target changed
(from `knowledgator/gliner-multitask-v1.0` INT8 → `onnx-community/
gliner_medium-v2.1` q4), and users with the old 1.37 GB bytes in
OPFS (either from a prior upload or a prior HF_MODEL_URL) loaded
them into a session that DOES roundtrip through the sentinel path
but is the wrong architecture (token-BIO not span-classifier). The
guest fell through to the token-BIO decoder and surfaced a
downstream `batch=N` shape error whose root cause was opaque.

Shipped safeguards (`ac7ff4e`):

- `configure()` fails fast if `onnxBytes.length > 600 MB` with a
  message pointing at the current target.
- Panel's mount `useEffect` catches that specific error, deletes
  the stale OPFS entries, and drops back to idle — user clicks
  Download without a DevTools detour.

### Notes

- The OPFS cache is unchanged in shape. The panel still downloads/
  caches the real onnx bytes; the bypass only affects what the FS
  provider serves to the guest during `predict-entities`.
- The sentinel scheme is specific to the adopt architecture where
  JS owns the ORT session lifecycle. `inference-provider-ort` still
  thinks it's loading a file. This is intentional — no WIT changes,
  and `inference-provider-ort` stays untouched.
- Proper fix (deferred): extend `host:onnx-runtime` WIT with a
  `load-by-name(name: string)` variant so `inference-provider-ort`
  can skip the file-read step entirely when compiled against the
  adopt-aware ORT primitive. Fixes both size and I/O overhead
  cleanly. Multi-day project.

## Post-shipping consolidation (2026-08-24)

Everything above is now history. Consolidated status of the
follow-ups that survived shipping:

### Closed

- ✅ **Panel wired end-to-end** (Wall-5 follow-up). App.jsx tab +
  full download/upload/OPFS flow live.
- ✅ **Reference fixture regen** (Wall-5 follow-up). `7a485ff` —
  fixture now matches `urchade/gliner_medium-v2.1`; the panel's
  compare-vs-fixture widget stops lying.
- ✅ **Panel auto-heal + size guard** (Wall-6 follow-up). `ac7ff4e` —
  stale OPFS bytes from a prior target auto-invalidate on next
  mount; oversized uploads fail fast at `configure()` time.
- ✅ **Adopt-sentinel bypass** (Wall-6 forcing function → Wall-7).
  `c89494c` — guest→JS `session.load` now moves ~33 bytes; the
  browser memfull cap is out of the picture.
- ✅ **Primitives V1 → V2 (21 funcs)** (fresh build). `b24bb21` —
  `fs-pread` + `fs-pwrite` wired into the trace shim + router
  `numFuncs` bump; fresh `cargo clean` builds green now.
- ✅ **Headless regression test** (v1.1 stretch item). `6ae803d` —
  `web/test/gliner-adopt.test.mjs` under `node --test`, ~3s wall
  time, asserts all 4 reference spans + score bounds. Auto-skips
  on missing prereqs so it doesn't fail on machines without the
  model bundle.
- ✅ **Primitives trace shim gated** (post-ship polish). `9004595` —
  `GLINER_TRACE=1` env or `?glinerTrace=1` URL param opts in;
  default = silent.
- ✅ **`words.rs` swap decision** (Wall-5 open Q). `bbfaffe` —
  stringcheese isn't published to crates.io + `fancy-regex` is real
  wasm payload; keep the local 100-line walker, document the
  sync-with-upstream discipline.

### Still open (all filed with clear paths)

- **Wall-5a — `list<u8>` marshal corruption inside variant arms.**
  Guest→host payloads of `tensor-data::uint8(list<u8>)` arrive as
  all-zeros on the JS host. Workaround: encode `span_mask` as int64
  and coerce to bool at the JS-side `witTensorToOrtTensor` (name-
  keyed). Proper fix lives in wasm-cm's marshal plan and needs
  variant-arm-payload dispatch to match top-level `list<u8>`
  behavior. See `wasm-cm-uint8-list-marshal-bug` memory.
- **Wall-6 — precise browser wasm-cm memfull cap.** Known to sit
  under 495 MB; exact number unmeasured. Would benefit from a
  browser-side sweep harness (SIZE_MB truncation + programmatic
  Extract). Manual to run.
- **`load-by-name(name: string)` WIT variant on `host:onnx-runtime`.**
  Proper fix for the sentinel bandage; would let
  `inference-provider-ort` skip the file-read step entirely when
  compiled against the adopt-aware ORT primitive. Also fixes I/O
  overhead. Multi-day project — needs WIT rev + provider rebuild +
  panel-side wiring.
- **Multitask 1.37 GB model retarget.** Sentinel bypass removes the
  marshal cap, but multitask is `UniEncoderTokenGLiNER` (token-BIO)
  not `UniEncoderSpanGLiNER`; different decoder path. Currently the
  guest's `is_span_classifier` detection routes it to the BIO
  decoder which needs shape-verification work to accept multitask's
  output layout. Deferred until the demand comes.
- **FP16 / Q4F16 graph-rewrite bug in `onnxruntime-web`**
  (`SimplifiedLayerNormFusion`). Reproduces on
  `onnx-community/gliner_medium-v2.1/model_fp16.onnx` and
  `model_q4f16.onnx` under both Node's and browser's onnxruntime-web
  builds. Loads fine under native `onnxruntime` (Python). Worth
  filing upstream — would unlock ~275-390 MB variants.
- **Native sibling crates** (`gliner-component-wasmos-host`,
  `gliner-component-wasmos-linked`). ~1100 lines mirroring the
  embed pair. Marginal value dropped once the headless regression
  landed (that IS the CI signal today). Add if a native reference
  CLI becomes useful.
- **Executorch-adopt-webgpu port.** Waiting on the executorch
  browser-webgpu stack to prove out at transformer scale. Tracked
  in the peer session.
