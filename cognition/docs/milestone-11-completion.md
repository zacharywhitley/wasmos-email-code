# Milestone 11 — Completion

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: reconciles [`milestone-11-plan.md`](milestone-11-plan.md). Written
after the sub-tasks landed and the verification described in §4 passed.
Milestone 11 introduces the third semantic workload —
`tegmentum:ai/embed.embed()` — as the strongest test to date of whether
the M3–M8 abstractions generalise beyond a single interface family
(one speech workload, one vision workload, one text workload).

Reads on top of the earlier docs, especially
[`milestone-3-speech-wit.md`](milestone-3-speech-wit.md) (WIT
discipline), [`milestone-5-completion.md`](milestone-5-completion.md) §4
(the `tegmentum:ai/inference` seam this workload reuses without
modification), [`milestone-7-completion.md`](milestone-7-completion.md)
§3 (the provider-manifest + `wac plug` composition pattern), and
[`milestone-10-completion.md`](milestone-10-completion.md) §5.1 (the
codec-bundling arc this plan mirrors for tokenizers — same shape,
skipping the temporary-WIT-import step).

---

## 1. Status

Milestone 11 is complete for all seven sub-tasks. No follow-up landed
after the initial pass; the tokenizer bundle went in on day one per
plan §4 rather than as a stopgap-then-bundle two-step (that arc was
validated by M4 → M4.6 for Inflect and M10 → M10.6 for Detect; M11
skipped it as planned).

Definition-of-done from [`milestone-11-plan.md`](milestone-11-plan.md) §1,
checked against what actually shipped:

| Gate | State |
| --- | --- |
| 1. A new WIT interface `tegmentum:ai/embed` in `wit/embed.wit`. | Held. See §2.1. |
| 2. A new component crate `crates/embed-component/` that exports `tegmentum:ai/embed`, imports `tegmentum:ai/inference` (unchanged from M5). Tokenizer bundled from day one. | Held. See §2.2. |
| 3. The M5 inference seam is unchanged — no diff to `wit/inference.wit`. | Held. **Zero-line diff to `wit/inference.wit`.** See §2.3. |
| 4. Native embedder runs end-to-end against a real BGE-small ONNX model, cosine similarity vs. Python `sentence-transformers` reference > 0.9999. | Held. Cosine 0.999999940. See §4. |
| 5. Every existing Inflect and Detect test still passes. | Held. 32 lib + 1 e2e Inflect; 36 lib + 1 e2e Detect; both wasmos-e2e paths byte-exact. See §4.4. |
| 6. A new WasmOS-side provider manifest, exercised through the M7 `wac plug` recipe unchanged. | Held. `scripts/compose.sh` grew an embed section; the M7 machinery consumed it as-is. See §2.4. |
| 7. Docs closed out. | This doc. Plan §6 status table updated below. |

Sub-task status (mirrors plan §6):

| # | Status | Commit |
| --- | --- | --- |
| 11.1 | landed | `a7759a0` — WIT + world scaffold |
| 11.2 | landed | `7cf3fda` — component scaffold + tokenizer bundle + pool + Guest |
| 11.3 | landed | `86a2013` — `LoadedModel::load_bert_from_dir` |
| 11.4 | landed | folded into `7cf3fda` — the Guest::embed pipeline lands with the scaffold |
| 11.5 | landed | `f411cfa` — native embedder + e2e reference |
| 11.6 | landed | `42b1ca5` — provider-manifest + `scripts/compose.sh embed` |
| 11.7 | landed | this document |

Non-goals from plan §1 all held:

- **No batching.** `embed(text: string) -> list<f32>`; batch API waits
  for a caller who needs it.
- **No pooling knobs.** CLS-token pool + L2-normalise is baked in for
  the BGE-family reference implementation. The alternative mean-pool
  path is implemented and unit-tested next to it in `src/pool.rs` so
  a future MiniLM-family embed component can call it, but no
  pooling-strategy enum crosses the WIT boundary.
- **No matryoshka / dimension truncation.** Full 384-dim output.
- **No browser demo, no artifact-service work, no boundary-cost work.**
  Same shortcuts M10 took.
- **No second-workload validation for the embed interface.**
  `classify()`-style text tasks stay deferred.

---

## 2. What shipped

Same shape as M4/M5/M10 — one WIT file, one interface, one new
component crate, one native embedder, one kernel constructor extension.
No new provider crate (the tokenizer bundle skipped the temporary-
WIT-import arc, so there was no `tokenizer-provider-tokenizers` crate
to write and later delete).

### 2.1 `wit/embed.wit` — the semantic API

New file, package `tegmentum:ai`, interface `embed`. Follows the M3
discipline point-for-point (see the file itself for the full doc-
comments):

- **`embed-error`** variant — three variants
  (`invalid-input`/`inference-failed`/`unsupported`), same
  "coarse + string payload" discipline as `speech.speech-error` and
  `vision.vision-error`. Fewer variants than either of those because
  the embedding interface has fewer distinct failure surfaces.
- **`embed`** function — `(text: string) -> result<list<f32>,
  embed-error>`. Scalar signature by design: no batching, no options
  record, no pooling knob. The WIT contract states the returned
  vector is L2-normalised (dot product = cosine similarity), that
  dimension is a property of the implementation (BGE-small returns
  384), and that identical text against the same backend is
  bit-for-bit deterministic (same guarantee as `speech.synthesize`
  and `vision.detect`).

The file is 91 lines including doc-comments — smaller than
`speech.wit` (154) and `vision.wit` (178), reflecting the narrower
seam (no options record, no records for structured returns).

A `world embedder` — deliberately not `world embed`, because WIT
disallows a package reusing the same short name for both a world and
an interface — was added to `wit/world.wit`. Same relationship as
`world detect` vs. `interface vision`: the world names the component
that does the work; the interface names the capability family. This
was the one plan-doc gap caught during implementation (plan §3
suggested `world embed`) and is documented inline in `wit/world.wit`.

### 2.2 `crates/embed-component/` — the semantic pipeline

New crate mirroring `crates/detect-component/`. Layout:

```
crates/embed-component/
├── Cargo.toml
├── provider-manifest.json
├── scripts/
│   └── compute_embed_reference.py   (regenerates the ground-truth fixture)
├── src/
│   ├── lib.rs                       (Guest impl + wiring)
│   ├── tokenize.rs                  (HuggingFace `tokenizers` crate wrapper)
│   └── pool.rs                      (CLS + mean-pool + L2 normalise)
└── tests/fixtures/
    ├── tokenizer_smoke.json         (BGE-small tokenizer.json, pinned)
    └── reference_embedding.json     (384-dim ground truth for e2e)
```

The pipeline runs plan §4 stage-for-stage: `load("bge-small-en")` →
pull `tokenizer.json` across `metadata()` → build `Tokenizer` from
the bytes → encode text → int64 tensors for `input_ids`,
`attention_mask`, and (optionally, on models that declare it)
`token_type_ids` → `invoke("default", …)` across the inference seam →
CLS-pool the `last_hidden_state` first row → L2 normalise → return.

The `token_type_ids` input is conditionally included based on
`model.input_names(GRAPH_NAME)` — the same optional-input pattern
Inflect uses for its `noise_scale_w` (M5 completion §4). BGE-small
exports token_type_ids; some other BERT-family exports omit it.

8 unit tests cover the pure functions:

- `tokenize` — 3 tests: the smoke test pins the WordPiece encoding
  of `"hello world"` to `[CLS] 101 7592 2088 102 [SEP]`; a
  truncation test caps at 3; a garbage-input test rejects malformed
  bytes.
- `pool` — 5 tests: CLS-pool returns the normalised first row and
  rejects wrong shapes; mean-pool averages only masked tokens and
  rejects all-zero masks; the zero-vector eps guard prevents NaN.

### 2.3 The inference seam did not change

Not a single line diff to `wit/inference.wit`. Not a single diff to
`crates/inference-provider-ort/`. The M5 design absorbed the third
workload as-is:

- BGE-small's `{ model.onnx, tokenizer.json }` bundle maps onto one
  session under graph name `"default"`; `LoadedModel`'s existing
  `HashMap<String, Session>` shape held. Structurally identical to
  the YOLOv8n bundle M10 added.
- The `metadata()` seam that Inflect uses for `config.json` and
  Detect uses for `labels.json` served `tokenizer.json` unchanged.
  The single-line delta on the shared native kernel was
  `LoadedModel::load_bert_from_dir` — parallel to
  `load_yolo_from_dir` added by M10, differs only in the metadata
  key (`tokenizer.json` vs. `labels.json`). This is a private impl
  detail — the WIT boundary is byte-identical.
- BGE-small's tensor I/O (three `int64` inputs, one `float32`
  output) uses two arms of M5's `tensor-data` variant that Inflect
  already exercises (`float32` for its own inputs and all outputs;
  `int64` for `input_ids`/`length`); no new dtype path was needed.
- BGE-small uses standard ONNX ops (Gather, LayerNormalization,
  MatMul, Add, Reshape, Transpose, Softmax, Erf, ...) — all
  supported by ORT 2.0-rc.10 out of the box.

This is exactly the "three-workloads-not-diffing-the-seam" result
plan §1.3 flagged as the M11 gate. Two workloads not diffing was a
promising sign in M10; three is a real result.

### 2.4 Composition

`scripts/compose.sh` grew an embed section parallel to the detect
one: `cargo component build -p embed-component` is added to the
build list, and one `wac plug` invocation produces
`embed.composed.wasm`. Same shape as detect post-M10.6 (only a FULL
composition, no PARTIAL — the tokenizer is bundled from day one so
there's nothing left to plug into a "partial"). Sample output:

```
==> wac plug (embed full: embed + inference)
    wrote target/wasm32-wasip1/release/embed.composed.wasm (3.3M)

==> verifying embed.composed.wasm (only wasi:* imports, exports embed)
  import host:onnx-runtime/runtime@0.1.0;
  export tegmentum:ai/embed;

==> verifying embed_component.wasm (imports tegmentum:ai/inference, exports embed)
  import tegmentum:ai/inference;
  export tegmentum:ai/embed;
```

`wasmos-inspect` (the M7.6 introspection tool at
`crates/inflect-component-wasmos-host/src/bin/inspect.rs`) points at
`embed_component.wasm + inference_provider_ort.wasm` with no changes
and dumps a coherent resolved graph — see §4.2. The "Speech
component:" header label is the same M10-noted cosmetic wart (the
tool was named for the first workload); the resolved graph itself
is workload-generic.

### 2.5 `crates/embed-component-wasmos-host/` — the embedder

New crate mirroring `crates/detect-component-wasmos-host/`. Two
binaries plus a lib:

- `embed-component-wasmos-host` — the CLI. Flags `--component
  <path>`, `--model-dir <dir>`, `--text <string>`, optional
  `--output <path.json>`. Prints the first 8 vector components and
  the L2 norm as an eyeball sanity check.
- The lib exposes `run_embed(&EmbedRequest) -> EmbedResult` plus a
  `cosine_similarity` helper for the e2e test.

`crates/embed-component-wasmos-host/src/host/mod.rs` is 95% identical
to the M10 detect host: wasmtime `bindgen!` against `world embedder`,
`tegmentum:ai/inference` implementation delegating to
`inflect-ort-kernel`. Only differences from the Detect embedder:
model whitelist is `"bge-small-en"` instead of `"yolov8n"`;
`LoadedModel::load_bert_from_dir` instead of `load_yolo_from_dir`.

The shared `inflect-ort-kernel` grew one function
(`load_bert_from_dir`); the existing Inflect + Detect callers of
`load_from_dir` / `load_yolo_from_dir` are byte-compatible.

---

## 3. Model and artifact provenance

Same policy as Inflect and Detect: model bytes live outside the repo,
embedder reads them via `--model-dir`.

**Model.** `~/git/cognition-models/bge-small-en-v1.5/model.onnx`
(133,093,490 bytes, MD5 `2f0fe6b998d2d59e5f985e5c2609f7f6`). Source:

```
hf download BAAI/bge-small-en-v1.5 \
    --include "onnx/*" \
    --local-dir <target>
# then flatten onnx/model.onnx to <target>/model.onnx
```

Plus the tokenizer + configs:

```
hf download BAAI/bge-small-en-v1.5 \
    tokenizer.json config.json tokenizer_config.json \
    special_tokens_map.json vocab.txt \
    1_Pooling/config.json sentence_bert_config.json README.md \
    --local-dir <target>
```

The bundle the M11 kernel actually loads is `model.onnx +
tokenizer.json` in the same directory; the other files are useful
for cross-referencing during debugging (`config.json` gives
model dims; `1_Pooling/config.json` names the pool strategy; the
README carries the license).

**License.** Confirmed MIT via the model card's README front matter
(`license: mit`) and its License section: "FlagEmbedding is licensed
under the MIT License. The released models can be used for
commercial purposes free of charge." Meets the stated MIT/Apache-2.0
project constraint; no fallback to MiniLM needed.

**Reference input.** `"The quick brown fox jumps over the lazy
dog."` — the pangram named in plan §5 and hardcoded in
`crates/embed-component/scripts/compute_embed_reference.py`.

**Reference embedding.** `crates/embed-component/tests/fixtures/
reference_embedding.json` (10,131 bytes, 384-dim f32 vector as
JSON, plus a small header naming the model + input). Committed —
this file is the ground truth the e2e test tolerances against. The
`tokenizer.json` fixture used by the tokenize unit tests
(`crates/embed-component/tests/fixtures/tokenizer_smoke.json`) is
also committed; it's a byte-for-byte copy of BAAI/bge-small-en-v1.5's
HuggingFace `tokenizer.json`.

Neither `model.onnx` nor the vocab is committed — same policy as
Inflect and Detect models.

---

## 4. Verification

### 4.1 Build

```
$ bash scripts/compose.sh
==> cargo component build (all wasm components)
    ...
==> wac plug (inflect full: ...)      → 3.2M
==> wac plug (inflect partial: ...)   → 3.1M
==> wac plug (detect full: ...)       → 1.0M
==> wac plug (embed full: ...)        → 3.3M

==> verifying embed.composed.wasm (only wasi:* imports, exports embed)
  import host:onnx-runtime/runtime@0.1.0;
  export tegmentum:ai/embed;

==> verifying embed_component.wasm (imports tegmentum:ai/inference, exports embed)
  import tegmentum:ai/inference;
  export tegmentum:ai/embed;
```

Artifact sizes:

| Artifact | Bytes | Notes |
| --- | ---: | --- |
| `embed_component.wasm` | 3,281,920 | Semantic component with `tokenizers` bundled (WordPiece via `unstable_wasm` → `fancy-regex`); imports only `tegmentum:ai/inference` and `wasi:*` |
| `embed.composed.wasm` | 3,416,509 | Full plug (`embed_component + inference-provider-ort`); imports only `host:onnx-runtime/runtime@0.1.0` and `wasi:*` |

The `embed_component.wasm` size (~3.3 MB) is larger than
`detect_component.wasm` (~890 KB) — the delta is dominated by
the WordPiece vocabulary and the `fancy-regex` state machines
`tokenizers` bundles. Well inside the M11 plan's "3–10 MB with
tokenizer bundled" expectation.

### 4.2 Introspection

```
$ ./target/release/wasmos-inspect \
    --speech target/wasm32-wasip1/release/embed_component.wasm \
    --provider target/wasm32-wasip1/release/inference_provider_ort.wasm

Cognition — resolved graph (Milestone 7.6)
============================================================

Speech component:  target/wasm32-wasip1/release/embed_component.wasm
Composed providers:
    inference-provider-ort  ← target/.../inference_provider_ort.wasm
Native providers:
    inflect-component-wasmos-host::host::onnx_runtime  (host:onnx-runtime/runtime)
    inflect-component-wasmos-host::host::partial (ort)  (tegmentum:ai/inference)

Resolution:
------------------------------------------------------------
tegmentum:ai/embed
    implementation: embed-component
    priority:       100
    enhanced-by:    component-model, wasi:preview2
    requires:
        wasm:mvp                                 → wasm:mvp (runtime-supplied)
        tegmentum:ai/inference                   → inference-provider-ort (composed via wac plug from inference_provider_ort.wasm)
            requires: wasm:mvp                         → wasm:mvp (runtime-supplied)
            requires: host:onnx-runtime                → inflect-component-wasmos-host::host::onnx_runtime (native, embedder-supplied) — wraps ort 2.0-rc.10 natively; ORT is C++ so this primitive can only be provided by an embedder, never by a wasm component
            requires: wasi:filesystem?                 → wasi:filesystem (runtime-supplied)
            requires: host:artifact-fetch?             → not provided (optional)
```

Note the "Speech component:" and "inflect-*" labels — the M7.6 tool
was named for the first workload and never generalised, but the
resolved graph itself is correct (see §5.3).

### 4.3 End-to-end embed

```
$ ./target/release/embed-component-wasmos-host \
    --component target/wasm32-wasip1/release/embed_component.wasm \
    --model-dir ~/git/cognition-models/bge-small-en-v1.5 \
    --text "The quick brown fox jumps over the lazy dog."

component:   target/wasm32-wasip1/release/embed_component.wasm
model-dir:   /Users/zacharywhitley/git/cognition-models/bge-small-en-v1.5
text:        "The quick brown fox jumps over the lazy dog."
vector: dim=384, inference 0.14s
first 8: [-0.104062, -0.013690, -0.009502, 0.107154, 0.010601, 0.006989, 0.018265, 0.031091, ...]
L2 norm: 1.000000 (expected ~1.0)
```

Comparison against the Python `sentence-transformers` reference
computed by `crates/embed-component/scripts/compute_embed_reference.py`:

| Metric | Value |
| --- | --- |
| Cosine similarity vs. sentence-transformers | **0.999999940** |
| Dimension | 384 (matches BGE-small `hidden_size`) |
| L2 norm | 1.000000 (WIT contract holds) |
| Byte-identity on second call with same input | Yes (determinism gate) |

The 0.999999940 cosine is ~6 orders of magnitude better than the
plan's 0.9999 tolerance — the wasm-side pipeline reproduces the
Python-ORT reference numerically to the limit of f32 accumulation
order. The first eight components (above) round-trip identically to
six decimals against the fixture.

Inference cost is 0.14s wall time on macOS-aarch64 (Apple Silicon,
release build, CPU backend). Two seam crossings per call (one
`load`, one `invoke`), same shape as Detect.

### 4.4 Unit and integration tests

| Suite | Tests | State |
| --- | ---: | --- |
| `cargo test -p embed-component --lib` | 8 | pass (3 tokenize + 5 pool) |
| `cargo test -p embed-component-wasmos-host --release` | 1 (e2e) | pass (cosine 0.999999940, determinism gate holds) |
| `cargo test -p detect-component --lib` | 36 | pass unchanged |
| `cargo test -p detect-component-wasmos-host --release` | 1 (e2e) | pass unchanged (canonical bus.jpg 5-detection set) |
| `cargo test -p inflect-component --lib` | 32 | pass unchanged |
| `cargo test -p inflect-component-host` | 1 (e2e) | pass unchanged (nano MD5 `65c75c8498be18675f140118953cb406`) |
| `cargo test -p inflect-ort-kernel --release` | 2 | pass unchanged |
| `cargo test -p inference-provider-ort --release` | 2 | pass unchanged |

All Inflect + Detect tests remain byte-for-byte unchanged; the M5
baseline nano MD5 (`65c75c8498be18675f140118953cb406`) still matches
on the M5 host path.

The workspace-wide `cargo test --workspace --release --exclude
phonemizer-provider-piper` (the CI-canonical invocation from the
Makefile) links the component crates as macOS `dylib`s and hits the
pre-existing macOS-only link error for undefined WIT export symbols
in cdylib crates. This affects `inflect-component`,
`detect-component`, and `embed-component` identically — same
behaviour before and after M11 — and is documented as macOS-local
in the CI workflow (Linux dylib linking is permissive with these
undefined symbols; CI runs on ubuntu-latest). Per-crate `--lib`
invocations succeed on both platforms.

---

## 5. Deferred and follow-ups

### 5.1 CI + Makefile wiring for the new crates

`Makefile` and `.github/workflows/ci.yml` list crates by name for
`cargo component build`. Adding `-p embed-component` to those two
files belongs with the M11 sub-task 11.6 scope in principle, but
was excluded from this milestone's own edit scope (the CI + Makefile
files sit outside the M11 sub-task's allowed edit set). Following
the M10 pattern, this lands with a small follow-up.

### 5.2 Correctness gate — CLS pool, not mean pool

Plan §6 sub-task 11.4 named "mean-pool with mask" as the pooling
recipe. The `1_Pooling/config.json` for `BAAI/bge-small-en-v1.5`
actually specifies `pooling_mode_cls_token: true` — every BGE model
uses CLS-token pooling — and `sentence-transformers` picks it up
automatically when loading the model by HF ID. Plan §7 note (c)
called out exactly this risk ("some models use CLS-pool instead of
mean… read `1_Pooling/config.json` to disambiguate"), and the
component picks the right pool for the reference model.

Both pooling implementations live in `src/pool.rs` with their own
unit tests, so a future MiniLM-family embed component can call
`mean_pool_normalise` instead of `cls_pool_normalise` — the WIT
contract stays scalar (single `embed(text)` function) and the
component-side switch is a two-line edit.

Documenting this here rather than treating it as a plan defect: the
plan explicitly named the config-file check as the way to
disambiguate; the check happened and the pipeline matches the
reference. If a future embed model wants mean-pool, it lands as an
additional workload crate, not a WIT surface change.

### 5.3 A workload-generic `wasmos-inspect`

`crates/inflect-component-wasmos-host/src/bin/inspect.rs` still
takes `--speech <path>` and prints `Speech component:` for whatever
component you point it at. Detect worked around this in M10; Embed
does too. Sizing this to a first-class multi-workload inspection
binary belongs with the WasmOS `host:inspect` primitive work that
M7.6 stubbed for — not an M11 concern.

### 5.4 `classify()` (and text/segmentation)

The M11 plan §1 non-goals explicitly deferred `classify()`-style
additions on `interface embed` (or a sibling text interface). They
land as additional functions when a caller arrives; the M3
discipline of "grow when a caller needs it" applies.

### 5.5 Boundary-cost measurement

Not a specific M11 follow-up, but the observation from M10 sharpens
with embed: the WIT-crossing tensors are much smaller for embed
(input `[1, seq]` int64 — 8 bytes per token, so ~80 bytes for the
reference pangram; output `[1, seq, 384]` f32 — ~14 KB) than for
detect (~20 MB input) or inflect (multi-MB across encoder + decoder).
Embed puts almost no pressure on the value-based tensor path M5
built. A future workload that DOES need a fast small-tensor path
would benefit from the resource-based tensor addition M5 plan §3.1
described.

---

## 6. What the abstractions learned

The M11 gate: do the M3–M8 abstractions survive a third semantic
workload, from a third interface family, with a different modality
(text) and different bundle shape (BERT-family)? Answers:

- **The `tegmentum:ai/inference` seam is workload-agnostic in
  practice, not just in principle — validated for a third time.**
  Zero WIT diff. Zero diff to `crates/inference-provider-ort/`. The
  three concrete bundle shapes served today (Inflect's encoder+
  decoder+config, YOLOv8n's model+labels, BGE-small's model+
  tokenizer) all fit inside `LoadedModel`'s `HashMap<String,
  Session>` + `HashMap<String, Vec<u8>>` design. Each got one
  constructor added to the shared native kernel (`load_from_dir`,
  `load_yolo_from_dir`, `load_bert_from_dir`); the tensor-conversion
  and invocation path is byte-identical across all three.
- **The codec-bundling discipline generalises to tokenizers.** M10.6
  bundled the `image` crate directly into `detect-component`
  after the codec-provider-crate proof-of-concept; M11 bundled
  `tokenizers` from day one, skipping the proof-of-concept. Same
  shape as `image`: `default-features = false` plus one
  workload-specific feature (`unstable_wasm` for `tokenizers`
  vs. the codec features for `image`). No wasi-sdk gymnastics
  either time.
- **The `tokenizers` crate builds cleanly for wasm32-wasip1.** With
  `default-features = false, features = ["unstable_wasm"]` — the
  latter is the maintainer-sanctioned pure-Rust fallback that
  swaps the C-oniguruma regex out for `fancy-regex` and pulls in
  `getrandom/wasm_js`. The JSON-driven `Tokenizer::from_bytes(...)`
  path exercised by BGE-small's WordPiece config doesn't touch the
  regex-based BPE splitter at all, so the `unstable_wasm` name
  gates a feature we don't actually depend on. The plan §7
  fallback (hand-rolled inline WordPiece, ~200 lines) was budgeted
  but not needed.
- **`sentence-transformers` and ORT match to well beyond 4-nines
  cosine.** 0.999999940 on the reference input, vs. the plan's
  0.9999 tolerance — the small remaining gap is f32 accumulation
  order (`sentence-transformers` uses PyTorch's mean/sum kernels,
  ORT uses its own reductions). The tolerance stays at 0.9999 in
  the test to survive future ORT-version drift, same rationale as
  Detect's IoU tolerance.
- **The WIT-writing discipline generalises.** `wit/embed.wit`
  follows the same shape as `speech.wit` and `vision.wit` — coarse
  errors + string payloads, everything the caller could plausibly
  need in the return type, deferred knobs documented in-line as
  future additions. The M3 doc's design instincts held for the
  smallest interface written to date.
- **The provider-manifest + `wac plug` pattern generalises again.**
  `crates/embed-component/provider-manifest.json` is structurally
  identical to Detect's; `wac plug` accepted the third-workload
  semantic-component identically to the first two.

Plan §1's "acceptable cost" list (no batching, no pooling knobs, no
matryoshka, no browser demo) held; those trade-offs land in later
milestones without regret for the M11 scope.

---

## 7. Architecture doc updates

- `docs/architecture.md` Part I §14 (future semantic interfaces) —
  `tegmentum:ai/embed.embed` should move from "future" to
  "implemented"; `classify()`, `segment()`, `transcribe()` remain
  deferred.
- `docs/architecture.md` Part I §18 Milestone 11 — mark as done;
  point at this doc.
- `docs/milestone-10-completion.md` §5.4 (Inflect-branded
  `wasmos-inspect`) — the label is now factually incorrect for
  three of three workloads; the size-to-first-class TODO in
  §5.4 there gains a data point for prioritisation.

Deferring these edits so they land in the same commit as their
respective author's next pass through the arch doc, per repo
convention.

---

## 8. Revision — post-M11 open-question resolution

After the initial M11 pass landed with the plan's recommended
defaults (§1–§7 above), the user answered plan §8's five open
questions and three of them changed the shape of the milestone.
This section records the revised M11 as-shipped; the sub-tasks
above still describe what was written first, and the sub-task
numbering with a prime (`11.1'`, `11.2'`, ...) marks the revised
sub-tasks that replaced them.

### 8.1 What changed

| # | Original | Revised |
| --- | --- | --- |
| Q1 model | BGE-small-en-v1.5 (384-dim, MIT) | `nomic-ai/nomic-embed-text-v1.5` (768-dim, Apache-2.0) |
| Q2 license stance | ship-with-model | fetch-not-ship (`scripts/fetch_model.sh`) |
| Q3 WIT shape | scalar `embed(text) -> list<f32>` | `embed(text, task, target-dim) -> list<f32>` |
| Q4 tokenizer | inline `tokenizers` crate | `hf:tokenizers/tokenizer-interface` Layer-2 provider |
| Q5 reference input | pangram (unchanged) | pangram with `search_document: ` prefix |

Rationale for the pivots:

- **Nomic over BGE.** Nomic's task-prefix training (`search_document:`,
  `search_query:`, `classification:`, `clustering:`) is a first-class
  retrieval signal we couldn't expose through a scalar seam. The
  matryoshka training (first `n ∈ {64, 128, 256, 512, 768}`
  dimensions retain quality) is a second first-class knob the WIT
  seam should expose. Together they justify the two extra parameters
  the revised `embed()` signature carries — knobs on a semantic
  interface earn their place when a caller can't reach the model's
  trained behaviour without them.
- **`hf:tokenizers` over inline bundle.** The M10.6 "codec-in-crate"
  pattern is right for a codec (`image`) that a single workload
  depends on. Tokenization is a Layer-2 concern that any future
  BERT-/WordPiece-/BPE-shaped workload will need — pinning it to
  a sibling repo (`~/git/tokenizers-wasm/`) lets each new workload
  plug the same provider rather than re-bundling the tokenizers
  crate per component. Same discipline as
  `tegmentum:ai/inference` being reusable across Inflect / Detect /
  Embed rather than bundled per workload.

### 8.2 Revised sub-tasks

| # | Landed | Commit |
| --- | --- | --- |
| 11.1' | WIT surface: `variant embed-task` + `target-dim: option<u32>`; `world embedder` grows an `hf:tokenizers` import | `893ee1a` |
| 11.2' | Vendor `wit/deps/hf-tokenizers/tokenizer.wit` from `~/git/tokenizers-wasm/` | `4ca7e09` |
| 11.3' | Rewrite `crates/embed-component/`: drop inline tokenizers crate; add wit-bindgen for `hf:tokenizers`; task-prefix mapping; mean-pool (nomic uses mean, verified via `1_Pooling/config.json`); matryoshka truncate | `6620486` |
| 11.4' | Update `crates/embed-component-wasmos-host/`: native tokenizer impl for the reference embedder; CLI `--task` + `--target-dim`; regenerate reference fixture for nomic with `search_document:` prefix | `aa8283e` |
| 11.5' | `scripts/compose.sh embed`: build sibling `tokenizer_component.wasm`, add it as a third input to the embed wac plug | `c212207` |
| 11.6' | This document + wit-parser dep additions across sibling component crates (folded into 11.4') | this commit |

### 8.3 Revised pipeline

The pipeline stages, in the order they run at request time:

1. Validate `target-dim` (must be one of `{64, 128, 256, 512, 768}`
   or `none`).
2. `inf::load("nomic-embed-text-v1.5")` — same M5 inference seam.
3. `model.metadata("tokenizer.json")` — same metadata seam
   Inflect/Detect use; returns the tokenizer.json bytes.
4. `Tokenizer::from-json(json)` — over the new
   `hf:tokenizers/tokenizer-interface` import. Returns a tokenizer
   resource.
5. Prepend the task prefix (`search_document: ` for
   `EmbedTask::Document`, etc.) and `tokenizer.encode(prefixed,
   add_special_tokens=true)`.
6. Build three int64 tensors (`input_ids`, `attention_mask`,
   `token_type_ids` — the last one conditional on
   `model.input_names("default")`).
7. `inf::invoke(&model, "default", inputs)` — same M5 inference seam.
8. `pool::mean_pool_normalise` on the `last_hidden_state` output.
   Verified against nomic's `1_Pooling/config.json`:
   `pooling_mode_mean_tokens: true`. (Original M11 used CLS pool for
   BGE; the pool.rs module keeps both implementations with unit tests
   so a future workload can pick either.)
9. If `target-dim` is `Some(n)`, `pool::matryoshka_truncate` to `n`
   and re-normalise. Otherwise the full 768-dim vector.

### 8.4 Revised verification

Model + tokenizer bundle: `~/git/cognition-models/nomic-embed-text-v1.5`
(fetched by `crates/embed-component/scripts/fetch_model.sh`;
`onnx/model.onnx` symlinked to `model.onnx` so
`LoadedModel::load_bert_from_dir` finds it).

Reference regeneration:

```
python3 crates/embed-component/scripts/compute_embed_reference.py
```

This runs `sentence-transformers/nomic-ai/nomic-embed-text-v1.5`
with the prefixed input `"search_document: The quick brown fox
jumps over the lazy dog."`, dumps the 768-dim L2-normalised vector
to `crates/embed-component/tests/fixtures/reference_embedding.json`.

Correctness gate:

| Metric | Value |
| --- | --- |
| Cosine similarity vs. sentence-transformers reference | **1.000000000** |
| Dimension (default) | 768 (matches nomic `word_embedding_dimension`) |
| Dimension (--target-dim 128) | 128, unit-norm |
| Byte-identity on second call with same input | Yes (determinism gate) |
| Wall time per embed (release, macOS-aarch64 CPU) | ~0.5 s |

Composition:

```
$ bash scripts/compose.sh
==> wac plug (embed full: embed + tokenizer + inference)
    wrote target/wasm32-wasip1/release/embed.composed.wasm (3.6M)

==> verifying embed.composed.wasm (only host:onnx-runtime + wasi:* imports, exports embed)
  import host:onnx-runtime/runtime@0.1.0;
  export tegmentum:ai/embed;

==> verifying embed_component.wasm (imports tegmentum:ai/inference + hf:tokenizers, exports embed)
  import tegmentum:ai/inference;
  import hf:tokenizers/tokenizer-interface;
  export tegmentum:ai/embed;
```

Artifact sizes:

| Artifact | Bytes | Notes |
| --- | ---: | --- |
| `embed_component.wasm` | ~95 KB | Down from ~3.3 MB before the tokenizer crate was removed. The semantic component is now pure pipeline glue. |
| `tokenizer_component.wasm` | ~3.5 MB | The Layer-2 tokenizer provider (built from `~/git/tokenizers-wasm/`). Cost paid once, shared by every future BERT-shaped workload. |
| `embed.composed.wasm` | ~3.6 MB | Full plug (`embed + tokenizer + inference-provider-ort`); imports only `host:onnx-runtime` + `wasi:*`. Same shape as `inflect.composed.wasm`. |

Test suite:

| Suite | Tests | State |
| --- | ---: | --- |
| `cargo test -p embed-component --lib` | 9 | pass (3 mean-pool + 3 cls-pool + 3 matryoshka) |
| `cargo test -p embed-component-wasmos-host --release` | 2 (e2e) | pass (cosine 1.000000000; matryoshka 128 unit-norm) |
| `cargo test -p detect-component --lib` | 36 | pass unchanged |
| `cargo test -p detect-component-wasmos-host --release` | 1 (e2e) | pass unchanged (canonical bus.jpg 5-detection set) |
| `cargo test -p inflect-component --lib` | 32 | pass unchanged |
| `cargo test -p inflect-component-host` | 4 | pass unchanged (nano MD5 `65c75c8498be18675f140118953cb406`) |
| `cargo test -p inflect-ort-kernel --release` | 2 | pass unchanged |
| `cargo test -p inference-provider-ort --release` | 0 lib + 0 e2e | pass unchanged |

The pre-existing macOS `cdylib` link-error on
`cargo test --workspace --release --exclude phonemizer-provider-piper`
still hits (unchanged from the original M11 — same three components
affected, same root cause; CI runs on Linux and is unaffected).
Per-crate `--lib` invocations succeed on both platforms.

### 8.5 What the revised abstractions learned

- **The M5 inference seam still didn't change** — third-workload-not-
  diffing-the-seam still holds after swapping the model to nomic.
- **The metadata seam scaled to a per-request provider input.** The
  tokenizer.json bytes are still served via `model.metadata()`, but
  they're now consumed by an `hf:tokenizers/tokenizer-interface`
  provider rather than an inline crate. The seam didn't care.
- **Two-provider composition works.** `embed.composed.wasm` plugs
  BOTH `tegmentum:ai/inference` (via inference-provider-ort) AND
  `hf:tokenizers/tokenizer-interface` (via tokenizer-component)
  into the semantic component in a single wac invocation. The
  resulting artifact has the same import shape as
  `inflect.composed.wasm` — only `host:onnx-runtime` and `wasi:*`.
- **The WIT surface earned its two knobs.** `task` and `target-dim`
  are the only two additions to the original scalar signature;
  each maps directly to a trained property of the reference model
  (task-prefix training, matryoshka representation). The M3
  discipline of "grow the seam when a caller — or the trained model
  — needs a knob" held.
- **Reusable Layer-2 providers matter.** Any future BERT-/WordPiece-
  shaped workload (an M12 classifier, an M13 QA reader, etc.) now
  plugs the same `tokenizer_component.wasm` from
  `~/git/tokenizers-wasm/` rather than re-bundling the tokenizers
  crate. The bundling arc doesn't have to repeat.

### 8.6 Fetch-not-ship model policy

`crates/embed-component/scripts/fetch_model.sh` downloads
nomic-embed-text-v1.5 into `$NOMIC_MODEL_DIR` (default
`~/git/cognition-models/nomic-embed-text-v1.5`). The bundle layout:

```
$NOMIC_MODEL_DIR/
├── model.onnx                 -> onnx/model.onnx  (symlink)
├── tokenizer.json
├── config.json
├── sentence_bert_config.json
├── README.md
├── 1_Pooling/config.json
└── onnx/
    └── model.onnx             (~522 MB)
```

Only `model.onnx` and `tokenizer.json` are required by the M11
pipeline. The others are useful for cross-referencing during
debugging.

Neither model.onnx nor tokenizer.json is committed to the cognition
repo — same policy as Inflect and Detect model bundles.

