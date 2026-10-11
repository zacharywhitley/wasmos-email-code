# Milestone 12 — Completion

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: reconciles [`milestone-12-plan.md`](milestone-12-plan.md).
Written after the seven sub-tasks landed and the verification
described in §4 passed. Milestone 12 introduces the second
implementation of the M11 `tegmentum:ai/embed` seam —
`crates/embed-e5-component/`, backed by
`intfloat/e5-small-v2` (33M params, 384-dim, MIT). Where M10 was
"Detect-to-Inflect (same seam, new family)" and M11 was
"Embed (third family, new seam)", M12 is
**same-seam-different-implementation** — the discipline Detect
brought to inference in M10, brought to `embed` in M12.

Reads on top of the earlier docs, especially
[`milestone-11-completion.md`](milestone-11-completion.md) §5–§8
(the WIT surface being pressure-tested by this milestone) and
[`milestone-10-plan.md`](milestone-10-plan.md) §4.6 (the "no diff
to the seam" gate this plan re-instantiates for `wit/embed.wit`).

---

## 1. Status

Milestone 12 is complete for all seven sub-tasks in a single pass.
No contingent 12.X was needed — the plan's "reject at the boundary"
answer for unsupported task/dim held empirically. WIT diff = 0 for
both `wit/embed.wit` and `wit/inference.wit`; the only WIT change
was `world embedder-e5` in `wit/world.wit`, which is a mechanical
addition parallel to `world embedder` (M11's nomic world) and
carries no interface-shape choices.

Definition-of-done from [`milestone-12-plan.md`](milestone-12-plan.md) §1,
checked against what actually shipped:

| Gate | State |
| --- | --- |
| 1. A new component crate `crates/embed-e5-component/` that exports `tegmentum:ai/embed` and imports `tegmentum:ai/inference` + `hf:tokenizers/tokenizer-interface`, both unchanged. | Held. See §2.2. |
| 2. A new world `embedder-e5` in `wit/world.wit`. `world embedder` untouched. | Held. See §2.1. |
| 3. `wit/embed.wit` unchanged. Zero-line diff. | Held. **Zero-line diff to `wit/embed.wit`.** See §2.1. |
| 4. The M5 inference seam unchanged. Zero-line diff to `wit/inference.wit` and `crates/inference-provider-ort/`. | Held. Fourth workload not diffing the seam. See §2.3. |
| 5. Native e5 embedder runs end-to-end against a real e5-small-v2 ONNX model, cosine similarity vs. Python `sentence-transformers` reference ≥ 0.9999. | Held. **Cosine 1.000000238.** See §4.3. |
| 6. Every existing test still passes. M11 nomic embed + M10 Detect + Inflect all byte-identical. | Held. See §4.4. |
| 7. `scripts/compose.sh` grows an `embed-e5` mode. | Held. Same three-input `wac plug` recipe as embed. See §2.4. |
| 8. Docs closed out. | This doc. |

Sub-task status (mirrors plan §6):

| # | Status | Commit |
| --- | --- | --- |
| 12.1 | landed | `053f42c` — `world embedder-e5` in `wit/world.wit`; WIT diff = 0 for `wit/embed.wit` |
| 12.2 | landed | `9800307` — `crates/embed-e5-component/scripts/fetch_model.sh` |
| 12.3 | landed | `46cf5a3` — component crate scaffold + `compute_embed_reference.py` + committed 384-dim fixture |
| 12.4 | landed | folded into `46cf5a3` — the Guest::embed pipeline + 5 unit tests (3 prefix + 2 target-dim) land with the scaffold |
| 12.5 | landed | `92e3712` — native embedder + e2e for all five acceptance cases |
| 12.6 | landed | `96f1561` — `scripts/compose.sh` grows the `embed-e5` recipe |
| 12.7 | landed | this document |

Non-goals from plan §1 all held:

- **No runtime model selection.** Model name is compile-time-baked
  (`MODEL_NAME = "e5-small-v2"`), same shortcut Inflect / Detect /
  Embed (nomic) took.
- **No reranker, no classifier.** Those are M13+.
- **No batching.** `embed(text: string, task, target-dim) -> list<f32>`
  unchanged from M11.
- **No browser demo.** M11 shipped a nomic panel in the browser demo
  (commit `cc0d192`); no parallel e5 panel lands with M12.

---

## 2. What shipped

Same shape as M11 — one new component crate, one new native embedder,
one new `world` entry. Zero WIT-interface changes.

### 2.1 `world embedder-e5` — the world, not the interface

`wit/embed.wit` is byte-identical to its M11-revised form. The full
WIT diff for M12 is:

```
$ git diff --stat wit/
 wit/world.wit | 43 +++++++++++++++++++++++++++++++++++++++++++
 1 file changed, 43 insertions(+)
```

The added lines are `world embedder-e5 { import inference; import
hf:tokenizers/tokenizer-interface; export embed; }` plus its doc-
comment, mirroring `world embedder` (M11) exactly. Naming rationale
inline in the doc-comment: "embedder-e5" (not "embed-e5") for the same
WIT-naming reason `embedder` was picked in M11 — a package can't
reuse the same short name for both a world and an interface.

The WIT-surface pressure test from plan §3 answered "no changes":

- `EmbedTask::Document` → `passage: ` prefix (e5's document-side).
- `EmbedTask::Query` → `query: ` prefix.
- `EmbedTask::Classification` → `Err(Unsupported)`.
- `EmbedTask::Clustering` → `Err(Unsupported)`.
- `target-dim: None` → 384.
- `target-dim: Some(384)` → 384.
- `target-dim: Some(n≠384)` → `Err(InvalidInput)`.

Each of these is a normal `EmbedError` variant already in the WIT
today — see `embed-error` in `wit/embed.wit`. The M3 discipline held:
the WIT names the general capability; each implementation documents
its subset. No caller has yet surfaced needing portable
classification/clustering across models; if one does, the follow-up
is to broaden `embed-task` (or add an opt-out variant like
`raw`), not preemptively.

### 2.2 `crates/embed-e5-component/` — the semantic pipeline

New crate parallel to `crates/embed-component/`. Layout:

```
crates/embed-e5-component/
├── Cargo.toml
├── provider-manifest.json
├── scripts/
│   ├── fetch_model.sh                 (downloads intfloat/e5-small-v2)
│   └── compute_embed_reference.py     (regenerates the ground-truth fixture)
├── src/
│   ├── lib.rs                         (Guest impl + wiring)
│   └── pool.rs                        (mean_pool_normalise — copied verbatim from M11)
└── tests/fixtures/
    └── reference_embedding.json       (384-dim ground truth for e2e)
```

The pipeline stages are the same six stages `embed-component`'s
pipeline uses, with two swap-outs:

1. `task_prefix(task)` returns `passage: ` for `Document`, `query: `
   for `Query`, and `Err(Unsupported)` for `Classification` /
   `Clustering`. (Nomic maps all four to a prefix.)
2. `validate_target_dim(target)` accepts only `None` / `Some(384)`;
   anything else returns `Err(InvalidInput)`. (Nomic accepts the
   five matryoshka dims.)

Everything else is identical: hf:tokenizers via the metadata seam
for `tokenizer.json`; three int64 BERT tensors (`input_ids`,
`attention_mask`, `token_type_ids`); mean-pool with attention mask;
L2-normalise. No matryoshka stage — e5-small-v2 was not trained as
a matryoshka representation.

**Pool reuse.** `src/pool.rs` in `embed-e5-component` is a copy of
`mean_pool_normalise` + the private `l2_normalise` helper from
`crates/embed-component/src/pool.rs`. Deliberately a copy, not a
cross-crate dep: (a) keeps the two component crates independently
buildable without pulling embed-component's `wasmos-provider-manifest`
custom section transitively, and (b) matches the "one crate per model"
discipline the plan §8 Q3 landed on. Copy is ~30 LOC.

8 unit tests in `embed-e5-component`:

- `pool` — 3 tests (mean-pool basics: averages masked tokens,
  rejects all-zero mask, rejects wrong shape).
- pipeline — 5 tests: `document_and_query_map_to_e5_prefixes`,
  `classification_is_unsupported`, `clustering_is_unsupported`,
  `target_dim_none_and_384_are_accepted`,
  `target_dim_non_384_returns_invalid_input`.

Plan §6 sub-task 12.4 called for "3 for prefix mapping (incl. the
two `Unsupported` cases); 2 for dim validation" — five tests total,
matching what landed.

### 2.3 The inference seam did not change (fourth time)

Not a single line diff to `wit/inference.wit`. Not a single diff to
`crates/inference-provider-ort/`. Not a single diff to the shared
native kernel — `LoadedModel::load_bert_from_dir` from M11.3 loads
the e5-small-v2 bundle unchanged (same `{model.onnx, tokenizer.json}`
shape as nomic's).

Two workloads not diffing was a promising sign in M10; three was the
M11 gate; four is now a durable result. `wit/inference.wit` has stayed
byte-identical since Milestone 5.

The e5-small-v2 ONNX export has the same BERT I/O contract as nomic:
three `int64` inputs (`input_ids`, `attention_mask`,
`token_type_ids`), one `float32` output (`last_hidden_state` shaped
`[1, seq, 384]`). The dim shrinks from 768 to 384; the shape family
is unchanged.

### 2.4 Composition

`scripts/compose.sh` grew an embed-e5 section parallel to the M11
embed one:

- `cargo component build -p embed-e5-component` is added to the
  build list.
- One `wac plug` invocation produces `embed-e5.composed.wasm` from
  the same three inputs the embed composition uses:
  `embed_e5_component.wasm + tokenizer_component.wasm +
  inference_provider_ort.wasm`.

The tokenizer and inference-provider artifacts consumed here are
byte-identical to the ones `embed.composed.wasm` consumes — the two
implementations of `tegmentum:ai/embed` share every downstream
provider. Sample output:

```
==> wac plug (embed-e5 full: embed-e5 + tokenizer + inference)
    wrote target/wasm32-wasip1/release/embed-e5.composed.wasm (3.7M)

==> verifying embed-e5.composed.wasm (only host:onnx-runtime + wasi:* imports, exports embed)
  import host:onnx-runtime/runtime@0.1.0;
  export tegmentum:ai/embed;

==> verifying embed_e5_component.wasm (imports tegmentum:ai/inference + hf:tokenizers, exports embed)
  import tegmentum:ai/inference;
  import hf:tokenizers/tokenizer-interface;
  export tegmentum:ai/embed;
```

`wasmos-inspect` (the M7.6 introspection binary) points at
`embed_e5_component.wasm + inference_provider_ort.wasm` unchanged
and dumps a coherent resolved graph — see §4.2. The same "Speech
component:" cosmetic wart applies (the tool was named for the first
workload); the resolved graph itself is workload-generic and reports
`implementation: embed-e5-component`.

### 2.5 `crates/embed-e5-component-wasmos-host/` — the embedder

New crate parallel to `crates/embed-component-wasmos-host/`. Two
binaries plus a lib:

- `embed-e5-component-wasmos-host` — the CLI. Flags `--component
  <path>`, `--model-dir <dir>`, `--text <string>`, optional
  `--task {document|query|classification|clustering}` (defaults to
  `query` to match the M12 reference input), optional `--target-dim`.
  Prints the first 8 vector components and the L2 norm as an
  eyeball sanity check.
- The lib exposes `run_embed(&EmbedRequest) -> EmbedResult` plus a
  `run_embed_raw()` variant that returns the raw
  `Result<Vec<f32>, EmbedError>` so the e2e test can positively
  assert on `Unsupported` / `InvalidInput`.

`crates/embed-e5-component-wasmos-host/src/host/mod.rs` is 95%
identical to the M11 sibling host: wasmtime `bindgen!` against
`world embedder-e5` (vs `embedder`), model whitelist accepts
`e5-small-v2` (vs `nomic-embed-text-v1.5`). Every other line —
including the entire hf:tokenizers implementation — is copy-paste.

---

## 3. Model and artifact provenance

Same fetch-not-ship policy as Inflect / Detect / Embed(nomic): model
bytes live outside the repo, embedder reads them via `--model-dir`.

**Model.** `~/git/cognition-models/e5-small-v2/model.onnx`
(133,093,468 bytes). Source:

```
bash crates/embed-e5-component/scripts/fetch_model.sh
# equivalent to:
hf download intfloat/e5-small-v2 \
    model.onnx tokenizer.json config.json \
    sentence_bert_config.json README.md \
    1_Pooling/config.json \
    --local-dir ~/git/cognition-models/e5-small-v2
```

Note: unlike `nomic-embed-text-v1.5` (whose `model.onnx` lives under
`onnx/` in the HF repo), `intfloat/e5-small-v2` has `model.onnx` at
the top level — no symlink is needed after `hf download`.

The bundle the M12 kernel actually loads is `model.onnx +
tokenizer.json` in the same directory; the other files are useful
for cross-referencing during debugging.

**Pooling verified.** `1_Pooling/config.json`:

```
{
    "word_embedding_dimension": 384,
    "pooling_mode_cls_token": false,
    "pooling_mode_mean_tokens": true,
    "pooling_mode_max_tokens": false,
    "pooling_mode_mean_sqrt_len_tokens": false
}
```

Mean-pool with attention mask — same recipe nomic uses. The M12
pipeline uses `pool::mean_pool_normalise` verbatim from the copy
in `src/pool.rs`.

**License.** Confirmed **MIT** via the HuggingFace repo's README
front matter (`license: mit`). Meets the stated MIT/Apache-2.0
project constraint.

**Reference input.** `"The quick brown fox jumps over the lazy
dog."` — the pangram named in plan §5 (unchanged from M11), with
the `query: ` prefix (e5's convention differs from nomic's
`search_document: `; the prefix mapping is the load-bearing part
of the M12 numerical gate).

**Reference embedding.** `crates/embed-e5-component/tests/fixtures/
reference_embedding.json` (10,158 bytes, 384-dim f32 vector as
JSON, plus a small header naming the model + input + task-prefix).
Committed — this file is the ground truth the e2e test tolerances
against.

Neither `model.onnx` nor `tokenizer.json` is committed — same policy
as every other model bundle.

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
==> wac plug (embed full: ...)        → 3.7M
==> wac plug (embed-e5 full: ...)     → 3.7M

==> verifying embed-e5.composed.wasm (only host:onnx-runtime + wasi:* imports, exports embed)
  import host:onnx-runtime/runtime@0.1.0;
  export tegmentum:ai/embed;

==> verifying embed_e5_component.wasm (imports tegmentum:ai/inference + hf:tokenizers, exports embed)
  import tegmentum:ai/inference;
  import hf:tokenizers/tokenizer-interface;
  export tegmentum:ai/embed;
```

Artifact sizes:

| Artifact | Bytes | Notes |
| --- | ---: | --- |
| `embed_e5_component.wasm` | 94,741 | Semantic component (no tokenizer bundled); imports only `tegmentum:ai/inference`, `hf:tokenizers/tokenizer-interface`, and `wasi:*`. |
| `embed-e5.composed.wasm` | 3,817,790 | Full plug (embed-e5 + tokenizer + inference-provider-ort); imports only `host:onnx-runtime/runtime@0.1.0` and `wasi:*`. |

Same size envelope as `embed_component.wasm` (94,631 bytes) and
`embed.composed.wasm` (3,817,680 bytes) — the two implementations
of `tegmentum:ai/embed` produce byte-for-byte comparable artifacts.

### 4.2 Introspection

```
$ ./target/release/wasmos-inspect \
    --speech target/wasm32-wasip1/release/embed_e5_component.wasm \
    --provider target/wasm32-wasip1/release/inference_provider_ort.wasm

Cognition — resolved graph (Milestone 7.6)
============================================================

Speech component:  target/wasm32-wasip1/release/embed_e5_component.wasm
Composed providers:
    inference-provider-ort  ← target/.../inference_provider_ort.wasm
Native providers:
    inflect-component-wasmos-host::host::onnx_runtime  (host:onnx-runtime/runtime)
    inflect-component-wasmos-host::host::partial (ort)  (tegmentum:ai/inference)

Resolution:
------------------------------------------------------------
tegmentum:ai/embed
    implementation: embed-e5-component
    priority:       100
    enhanced-by:    component-model, wasi:preview2
    requires:
        wasm:mvp                                 → wasm:mvp (runtime-supplied)
        tegmentum:ai/inference                   → inference-provider-ort (composed via wac plug from inference_provider_ort.wasm)
            requires: wasm:mvp                         → wasm:mvp (runtime-supplied)
            requires: host:onnx-runtime                → inflect-component-wasmos-host::host::onnx_runtime (native, embedder-supplied) — wraps ort 2.0-rc.10 natively; ORT is C++ so this primitive can only be provided by an embedder, never by a wasm component
            requires: wasi:filesystem?                 → wasi:filesystem (runtime-supplied)
            requires: host:artifact-fetch?             → not provided (optional)
        hf:tokenizers/tokenizer-interface        → UNRESOLVED
```

The `implementation: embed-e5-component` line is the wasmos-inspect
demonstrating it correctly identifies the second implementation of
the seam. The `hf:tokenizers UNRESOLVED` line is expected — we
didn't pass a tokenizer provider on the CLI; the reference
embedder satisfies it natively and the composed artifact plugs it
via wac (see §2.4).

### 4.3 End-to-end embed-e5

```
$ ./target/release/embed-e5-component-wasmos-host \
    --component target/wasm32-wasip1/release/embed_e5_component.wasm \
    --model-dir ~/git/cognition-models/e5-small-v2 \
    --text "The quick brown fox jumps over the lazy dog."

component:   target/wasm32-wasip1/release/embed_e5_component.wasm
model-dir:   /Users/zacharywhitley/git/cognition-models/e5-small-v2
text:        "The quick brown fox jumps over the lazy dog."
task:        query
target-dim:  None
vector: dim=384, inference 0.151s
first 8: [-0.028040, 0.030554, 0.016157, 0.037664, 0.006511, 0.058206, 0.065188, -0.026592, ...]
L2 norm: 1.000000 (expected ~1.0)
```

Comparison against the Python `sentence-transformers` reference
computed by `crates/embed-e5-component/scripts/compute_embed_reference.py`:

| Metric | Value |
| --- | --- |
| Cosine similarity vs. sentence-transformers | **1.000000238** |
| Dimension | 384 (matches e5-small-v2 hidden size) |
| L2 norm | 1.000000 (WIT contract holds) |
| Byte-identity on second call with same input | Yes (determinism gate) |

The 1.000000238 cosine — the >1.0 magnitude is a floating-point
rounding artifact of accumulating dots-of-nearly-unit-vectors in
f32 — is well above the plan's 0.9999 tolerance. The first eight
components round-trip identically to six decimals against the
fixture.

Inference cost is ~0.15s wall time on macOS-aarch64 (Apple Silicon,
release build, CPU backend) — faster than the ~0.5s for M11 nomic,
which is expected: e5-small-v2 is 33M params (vs nomic's ~137M).

### 4.4 Unit and integration tests

| Suite | Tests | State |
| --- | ---: | --- |
| `cargo test -p embed-e5-component --lib` | 8 | pass (3 pool + 5 pipeline) |
| `cargo test -p embed-e5-component-wasmos-host --release` | 3 (e2e) | pass — all five acceptance cases hit inside three test functions (cosine + dim + determinism in one; the two reject-at-boundary cases each in their own test) |
| `cargo test -p embed-component --lib --release` | 9 | pass unchanged |
| `cargo test -p embed-component-wasmos-host --release` | 2 (e2e) | pass unchanged — nomic cosine 1.000000000 still holds |
| `cargo test -p detect-component --lib --release` | 36 | pass unchanged |
| `cargo test -p detect-component-wasmos-host --release` | 1 (e2e) | pass unchanged (canonical bus.jpg 5-detection set) |
| `cargo test -p inflect-component --lib --release` | 32 | pass unchanged |
| `cargo test -p inflect-component-host --release` | 1 (e2e) | pass unchanged (nano MD5 `65c75c8498be18675f140118953cb406`) |
| `cargo test -p inflect-ort-kernel --release` | 2 | pass unchanged |

The M11 nomic cosine is byte-for-byte identical to what M11 shipped
(1.000000000), the M5 baseline nano MD5 still matches, and the M10
bus.jpg detection set is unchanged — all three existing workloads
prove unaffected by the M12 addition.

The pre-existing macOS `cdylib` link-error on `cargo test --workspace
--release --exclude phonemizer-provider-piper` still hits (unchanged
from M11), now affecting a fourth semantic component
(embed-e5-component) with the same root cause — `#[cfg(target_arch =
"wasm32")]`-gated `bindings::export!` macro fixes the wasm side but
not the native cdylib. CI runs on Linux and is unaffected. Per-crate
`--lib` invocations succeed on both platforms.

---

## 5. Deferred and follow-ups

### 5.1 CI + Makefile wiring for the new crates

**Landed** in commit `0c2af56`.

Same follow-up as M11 §5.1: `Makefile` (`WASM_CRATES`) and
`.github/workflows/ci.yml` list crates by name for
`cargo component build`. Adding `-p embed-e5-component` to those two
files belongs with the M12 sub-task 12.6 scope in principle but was
excluded from the M12 edit scope (same reasoning as M11 §5.1 — the
CI + Makefile files sit outside the M12 sub-task's allowed edit set).
Following the M11 pattern, this landed in a small follow-up:
`Makefile` grew `-p embed-e5-component` in `WASM_CRATES_BUILD` and
`embed_e5_component.wasm` / `embed-e5.composed.wasm` in the
`WASM_ARTIFACTS` / `COMPOSED_ARTIFACTS` size gates (94,741 bytes for
the semantic component — well inside the pre-existing
`[4 KiB, 25 MiB]` envelope, no gate change needed).
`.github/workflows/ci.yml`'s `build-wasm` job grew the same crate
list + artifact entries; the `test-with-models` job grew
`-p embed-e5-component-wasmos-host` alongside the M11 nomic host and
`scripts/fetch-ci-models.sh` grew an `intfloat/e5-small-v2` fetch
that stages `model.onnx + tokenizer.json` under `$MODELS_ROOT/e5-small-v2/`
(self-skip on fetch failure, matching nomic / yolov8n's degradation).

### 5.2 `crates/embed-e5-component-wasmos-linked/`

**Landed** in commit `2df049e`.

M11 shipped both an `embed-component-wasmos-host/` (raw wasmtime,
plain component) AND an `embed-component-wasmos-linked/` (wasmos-
runtime-linked, composed artifact) — the two-embedder discipline
from `docs/wasmos-integration-plan.md`. Plan §5 only required the
`-wasmos-host` embedder for M12; the wasmos-linked parallel crate is
a mechanical clone plus the ORT + wasmos-runtime deps identical to
`embed-component-wasmos-linked/`. Landed as a fork of the M11
sibling with three deltas: (1) default composed-artifact path is
`embed-e5.composed.wasm`, (2) preopen mount + env var switch to
`/models/e5-small-v2` + `E5_MODEL_DIR`, and (3) the e2e asserts the
M12 five acceptance cases (cosine ≥ 0.9999, dim = 384,
Classification → `Err(Unsupported)`, non-384 `target-dim` →
`Err(InvalidInput)`, determinism) through the composed path via
`wasmos-runtime`.

Numerical result: cosine **1.000000238** vs the reference fixture —
bit-identical to the non-linked M12 e5 sibling's cosine (see §4.3
above), confirming the composed-plug path adds zero drift. The e2e
uses `wasmos-host-primitives-w47` for the shared native
`host:onnx-runtime/runtime@0.1.0` impl (that crate landed in
`88e0f4c` → `69a5315`; migration folded into the same wasmos-linked
sibling touch).

### 5.3 `world embedder-e5-composed`

**Not added** — the wasmos-linked embedder in §5.2 reuses the M11
`world embedder-composed` binding directly. Both `embed.composed.wasm`
and `embed-e5.composed.wasm` have byte-identical import/export shape
(import `host:onnx-runtime/runtime@0.1.0`; export
`tegmentum:ai/embed`, nothing else beyond `wasi:*`), so a single WIT
world binds both without any `wit/world.wit` diff. This preserves
M12's WIT-diff-zero discipline for the semantic seams and extends it
to the follow-up. Rationale in the linked crate's
`src/host/mod.rs` docstring.

### 5.4 Broadening `embed-task` for portable classification

Plan §3 named the tension: e5-small-v2 was not trained on
`classification`/`clustering`, and returning `Unsupported` shifts
the burden to the caller if they want portable classification
embeddings across model implementations. If a caller shows up
needing exactly that, the follow-up is to broaden the variant
(`retrieval-source` / `retrieval-query` / generic `passthrough`, or
an `option<embed-task>` for "no prefix"). Not preemptively — the
M3 discipline of "grow when a caller needs it" applies.

### 5.5 Browser demo panel for embed-e5

**Landed** in commit `3171447`.

M11 shipped a nomic panel in the browser demo (commit `cc0d192`).
The M12 e5 parallel panel landed as a third tab in `web/src/App.jsx`
alongside Speech (Inflect) and Embed (nomic). `EmbedE5Panel.jsx` is
a line-for-line fork of `EmbedPanel.jsx` with three deltas: model
URLs point at `intfloat/e5-small-v2`, default task is `query` (M12
reference-fixture convention), and the `target-dim` <select> is
disabled + fixed at 384 (e5 is not matryoshka; the component
rejects any other value with `Err(InvalidInput)`). Shared infra
(`web/src/host/inference.js`, `web/src/host/tokenizer.js` stub,
tokenizer WIT bundling via `wac plug`) was reused verbatim; no
tokenizer-side change was needed since e5 uses the same WordPiece
vocab shape as nomic. `web/src/host/inference.js` gained one new
model name (`e5-small-v2`) in its `ACCEPTED_MODELS` set, and
`loadNomicNow` was renamed to `loadBertBundle` to reflect the
shared BERT-shaped session/metadata path both models now use
(only the hidden-size dim differs). New build recipe:
`web/scripts/build-embed-e5-component.mjs` + a
`build:component:embed-e5` npm script parallel to the M11
`build:component:embed`.

### 5.4 Broadening `embed-task` for portable classification

Plan §3 named the tension: e5-small-v2 was not trained on
`classification`/`clustering`, and returning `Unsupported` shifts
the burden to the caller if they want portable classification
embeddings across model implementations. If a caller shows up
needing exactly that, the follow-up is to broaden the variant
(`retrieval-source` / `retrieval-query` / generic `passthrough`, or
an `option<embed-task>` for "no prefix"). Not preemptively — the
M3 discipline of "grow when a caller needs it" applies.

### 5.5 Browser demo panel for embed-e5

M11 shipped a nomic panel in the browser demo (commit `cc0d192`);
adding a parallel e5 panel (or a "which embed backend?" selector)
would be the first place a caller might legitimately want the
runtime-model-selection knob plan §1 non-goaled. Deferred to a
future M12.X or M13.

---

## 6. What the abstractions learned

The M12 gate: does the M3–M11 abstraction stack absorb a second
implementation of an existing seam — with different trained
vocabulary and no matryoshka — via reject-at-the-boundary alone,
holding WIT diff = 0? Answers:

- **The `wit/embed.wit` interface earned "no changes".** Two
  implementations of the seam now coexist; the WIT surface didn't
  need to grow. Where nomic's four task prefixes populate the
  `embed-task` variant, e5's two-task vocabulary uses two of them
  and rejects the other two with a variant already in the WIT
  (`unsupported`). Where nomic's matryoshka honours five
  `target-dim` values, e5 accepts two of them (`None`,
  `Some(384)`) and rejects the rest with a variant already in the
  WIT (`invalid-input`). Neither answer required a shape change.
- **The `tegmentum:ai/inference` seam is workload-agnostic for a
  fourth workload.** Zero WIT diff. Zero diff to
  `crates/inference-provider-ort/`. Zero diff to
  `crates/inflect-ort-kernel/` — e5-small-v2 loads through the
  existing `LoadedModel::load_bert_from_dir` unchanged; the bundle
  shape is `{model.onnx, tokenizer.json}` (same as nomic), only
  the numerical contents differ.
- **The hf:tokenizers Layer-2 provider absorbed a second consumer.**
  `tokenizer_component.wasm` (vendored) plugged into
  `embed-e5.composed.wasm` byte-identically to how it plugged into
  `embed.composed.wasm` — same artifact, second use. This is the
  first place in the repo where a Layer-2 provider validates its
  reusability across two workload implementations, not just two
  workload families. Confirms the M11.3' rationale for pulling
  tokenizer out of embed-component was correct.
- **One-crate-per-model is the right shape.** Plan §8 Q3 named the
  choice: one crate per model (chosen) vs. compile-time feature
  flag vs. runtime dispatch (would need a WIT model-selection knob).
  The chosen shape kept the two component crates independently
  buildable; kept the WIT surface unchanged; kept the pool code
  copy small (~30 LOC of `mean_pool_normalise` + `l2_normalise`);
  and cleanly composed via the existing three-input `wac plug`
  recipe.
- **The plan aborted to zero contingent 12.X.** The reject-at-the-
  boundary answer held empirically — no caller surfaced needing
  portable classification/clustering; no `target-dim` collision;
  no numerical drift beyond the 0.9999 tolerance. The M3
  discipline of "grow when a caller needs it" was tested and held.

Plan §1's non-goals (no runtime model selection, no reranker/
classifier, no batching, no browser demo) held; those trade-offs
land in later milestones without regret for the M12 scope.

---

## 7. Architecture doc updates

- `docs/architecture.md` Part I §14 (future semantic interfaces) —
  updated to list `intfloat/e5-small-v2` alongside the M11 nomic
  implementation of `tegmentum:ai/embed.embed`. Same as-shipped
  discipline as M11's §14 update.
- `docs/architecture.md` Part I §18 Milestone 12 — would mark as
  done; deferred to a future architecture-doc refresh per repo
  convention (M11 §5 above notes the same deferral pattern).
