# Phase 5 / Phase 6 real bridges — TVM LLM + ORT LLM

Both engine adapters land skeletons + Backend trait patterns; the
real inference bridges below are multi-day ML work. This doc
pins the concrete API surface + open questions each bridge must
resolve so the next slice can start without re-discovery.

## Phase 5 — `cognition-tvm-llm-adapter` real bridge

**Skeleton state:** single-file `TvmLlmEngine` in
`crates/cognition-tvm-llm-adapter/src/lib.rs` returns
`UnsupportedTask` on `load()` (commit `d027c97`, 2026-09-04).

**Real slice needs:**

1. **Refactor to Backend-trait pattern** matching
   `cognition-ggml-adapter` + `cognition-ort-llm-adapter`:
   - Add `backend.rs` with `Backend` trait
     (`load / open_session / generate / snapshot_session /
     restore_session / trim_session_to`).
   - Add `noop.rs` with a `NoopBackend` for shape tests.
   - Rewrite `adapter.rs` as `TvmLlmEngine<B: Backend>`.
   - `lib.rs` becomes `pub use` re-exports.
2. **`TvmRtBackend`** — real Backend impl feature-gated behind
   `--features tvm-rt`. Bridges to `tvm-rt-wasm`
   (`~/git/tegmentum/tvm-rt-wasm/`, currently serving VITS
   inference for Piper). Concrete steps:
   - Load path: mmap `.so` + read a `graph.json` sidecar
     describing input/output tensor topology + tokenizer TRI.
   - Session state: TVM graph runtime module + explicit KV
     tensor pool. Preallocate KV based on declared `n_ctx`.
   - Generate: autoregressive decode loop calling
     `graph.run(inputs)`; extract logits, sample, append token
     to KV pool.
   - `snapshot_session`: serialize the KV tensor + decode
     cursor to a byte blob (header + raw NDArray bytes).
     `restore_session`: rehydrate.
   - `trim_session_to`: rewind the KV tensor cursor + zero
     positions past `keep_tokens`.
3. **LLM-shape TVM artifact contract** — pin a `graph.json`
   schema listing tokenizer TRI, KV shape (`[layer, seq,
   head, dim]`), sampler defaults. Publish as spec §23.1.

**Open questions:**
- TVM Unity compiled models produce a `.so` per (arch, precision)
  combo. How does the resolver rank multiple artifacts under one
  ModelRef? Likely: `Constraints::target` maps to arch, precision
  to precision axis; resolver picks the best match.
- KV tensor lives on the same device as the graph. Multi-device
  (partial GPU offload) needs TVM Unity's device-slice API — is
  the shape stable across TVM versions?

## Phase 6 — `cognition-ort-llm-adapter` real bridge

**Skeleton state:** full Backend/NoopBackend scaffold landed
upstream (`crates/cognition-ort-llm-adapter/src/`). `NoopBackend`
returns EngineFailure on `generate`.

**Real slice needs:**

1. **`OrtGenAiBackend`** or a homegrown `OrtKvBackend` — pick one:
   - **Option A: `ort-genai` crate** (Rust bindings to ONNX Runtime
     GenAI extensions). Cleanest — handles the autoregressive
     decode loop + KV plumbing internally. Downside: adds a
     heavy transitive dep and depends on ort-genai being usable
     on our targets.
   - **Option B: `ort` (v2.0.0-rc.10, already a workspace dep for
     the image-inference adapter) + hand-rolled decode loop**.
     Full control; more code. LLM-shape ONNX has known input
     tensor topology (`input_ids: [1, seq]`, `attention_mask:
     [1, seq]`, `past_key_values: [n_layer, 2, 1, n_head,
     seq, head_dim]`, one per layer) and output topology
     (`logits: [1, seq, vocab]`, `present_key_values`).
2. **Sampler chain** — reuse `cognition_llm::sampler` or wrap
   `ort-genai`'s built-in samplers.
3. **`snapshot_session` / `restore_session`** — serialize the
   present-KV tensor pool + decode cursor. Header +
   flat-NDArray bytes; matches the ggml adapter's snapshot
   discipline.
4. **`trim_session_to`** — zero KV positions past `keep_tokens`;
   reset decode cursor.

**Open questions:**
- ort-genai availability on wasm32-wasip2 (browser lane) — the
  crate is native-only today. Browser LLM inference through
  ORT waits on either ORT WebGPU EP maturing (see the existing
  wasi-nn ORT WebGPU adapter) OR ort-genai adding a wasm target.
- Which ONNX Runtime execution provider by default? XNNPACK for
  CPU; CoreML on Apple; CUDA on Linux w/ NVIDIA; ORT's session
  builder picks based on availability at load. Session-open
  options need to plumb through the EP selection.

## Cross-cutting

Both bridges gain immediate access to Phase 1.6 KV persistence
(`FsPrefixCache` + `session_cache::generate_with_warm` +
`SessionOwnedGeneration` + `ChatBuilder::with_cache`) — the
`snapshot / restore / trim_to_position` seam already exists on
the trait; each real Backend just needs to implement those seams
on its own engine's native state.

Cross-crate wiring is proven by
`crates/cognition-ort-llm-adapter/tests/facade_wiring.rs`
(commit `bb2dc89`, 2026-09-04) — when the real Backend swaps in
place of NoopBackend, that test's "EngineFailure from noop"
branch flips to a real generate + persist assertion.
