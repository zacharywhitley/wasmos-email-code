# L-tier spike notes — new-capabilities 2026-10-04

Three capabilities deferred past the Tier S + Tier M scaffolding
pass.  Each needs a focused spike before implementation is realistic.

Sibling of `docs/new-capabilities-plan-2026-10-04.md` (which has the
full plan).  These three are the "spike first" items from that plan.

---

## L1 — Text-to-image (SDXL-Turbo / SD-1.5)

**Goal.** Prompt in, 512×512 RGB image out.  Model-tier: SDXL-Turbo
(1-step distilled; ~5 GB fp16, ~2.5 GB Q4) or SD-1.5 (classic, ~4 GB
fp16, 20–50 denoising steps).  Browser demo stops at single-prompt,
single-image; no inpainting / LoRA / ControlNet in scope.

**Pipeline shape.**

1. **CLIP text encoder** — reuse the Tier-S3 CLIP work.  The text
   encoder from `openai/clip-vit-large-patch14` (SDXL) or
   `openai/clip-vit-base-patch32` (SD-1.5) hashes the prompt into a
   `(77, 768)` conditioning embedding.
2. **UNet denoising** — the heavy half.  SDXL-Turbo at fp16: ~3 GB
   weights + ~2 GB activations.  Must shard across multiple WebGPU
   buffers; Dawn's single-buffer 2 GB cap bites hard.
3. **VAE decoder** — latent (4, 64, 64) → RGB (3, 512, 512).  Small
   (~250 MB) and fast relative to the UNet.

**Decision point: ggml-webgpu vs ORT WebGPU.**

| Axis                     | ggml-webgpu                                   | ORT WebGPU                                      |
|--------------------------|-----------------------------------------------|-------------------------------------------------|
| Weights format           | GGUF (Q4_K_M quantization native)              | ONNX; quantization via onnxruntime-genai       |
| 4 GB wasm linear-memory  | Weights load via browser:webgpu buffer upload | Weights load via onnxruntime-web's bind-input  |
| UNet attention kernels   | ggml-cuda port is production-grade            | ORT WebGPU has fused Attention since EP v4.19  |
| Memory tuning            | Explicit — caller sizes each buffer           | Opaque — ORT's planner decides                 |
| Browser tooling          | `cognition-ggml-webgpu-consumer` lane LIVE   | `host:onnx-runtime` lane LIVE                  |
| Diffusers reference      | llama.cpp has WIP `diffusion.cpp` branch     | onnxruntime-genai has `diffusers_pipeline.py`  |

**Spike plan.**

1. **Memory feasibility.**  On an M2 Max + Safari 18, confirm the
   UNet fp16 weights fit in a single GPUBuffer.  If not, we need
   either:
   - weight sharding (split large matmuls into two buffer halves),
     OR
   - Q4_K_M quantization that drops the UNet to ~800 MB.
2. **Minimum generation.**  Boot `cognition-ggml-webgpu-consumer`
   with SDXL-Turbo GGUF, run one denoising step, and check the
   output latent against a reference impl's output on the same prompt.
3. **Decision & composition.**  Pick ggml-webgpu or ORT based on
   step 1; land the semantic crate accordingly.

**Owner cost estimate.** 2–4 weeks on the chosen path; longer if
both need custom WGSL kernels for fused Attention.

**Status.** Spike only — no code written.  REF entries intentionally
not added until the decision point lands.

---

## L2 — Speaker diarization (pyannote)

**Goal.** Audio stream in, per-segment `(start, end, speaker_id)`
tuples out.  Model-tier: `pyannote/speaker-diarization-3.1`.

**Blocker.** Pyannote's HF repos don't ship an ONNX export.  The
model is a composition of a speech-brain-trained segmentation
network + a `scikit-learn` AgglomerativeClustering postprocess; the
clustering half can't be ONNX-exported without a surgical rewrite.

**Spike plan.**

1. **Isolate the ONNX-exportable half.**  The segmentation front-end
   (`pyannote/segmentation-3.0`) is a pure PyTorch module —
   `torch.onnx.export` with `dynamic_axes={time: 1}` should work.
   Validate on a 10 s fixture against the pyannote reference.
2. **Port the clustering half to Rust.**  AgglomerativeClustering
   with cosine distance is ~100 LOC.  Decide: inline into the
   diarize crate or publish as `crates/cognition-cluster/` for
   reuse.
3. **Streaming shape.**  Pyannote processes windowed chunks; map to
   `wasi:io/streams` input + a `list<speaker-segment>` return
   emitted at EOF or per-window.

**Status.** Spike only — Tier M3's face-detect pattern is a closer
match (anchor decode + NMS) than any ONNX-shape we have.

---

## L3 — Audio enhancement / denoise

**Goal.** Noisy audio in, denoised audio out.  Model-tier: RNNoise
(~90 KB GRU) or `facebook/denoiser` (~15 MB).

**Blocker.** Streaming shape over `wasi:io/streams` is new ground
for the cognition semantic seams — every existing audio crate
(VAD, Whisper, Piper) is batch-shaped.

**Spike plan.**

1. **Compile RNNoise to wasm.**  Pure C, no dependencies; wasi-sdk
   builds it in one `clang` invocation.  Package as a
   `tegmentum:ai/denoise-audio` provider world (no inference
   seam — the model is baked in).
2. **Streaming WIT shape.**
   ```wit
   interface denoise-audio {
       denoise: func(
           input: input-stream,
           output: output-stream,
       ) -> result<_, denoise-error>;
   }
   ```
   Component owns a 10 ms frame buffer; pulls input, pushes output,
   runs the RNNoise frame every 160 samples (16 kHz).
3. **Panel integration.**  Wire into `VadRuntimePanel` (same mic
   stream shape) or a dedicated DenoisePanel.

**Status.** Spike only — the streaming WIT shape is probably
worth factoring out before shipping any of the three.

---

## Why these are deferred (not scrapped)

- **L1** has the biggest demo payoff but is the largest arc.  Memory
  tuning + kernel quality dominate; neither is something to figure
  out in the same pass as "scaffold eight new ORT single-shots."
- **L2** has niche demand (meetings, podcasts) and real export
  work upstream.  Doable, but less widely applicable than S/M-tier.
- **L3** is small (RNNoise is tiny) but introduces a new WIT shape
  (streaming audio-to-audio).  Shipping that shape well is a
  multi-session effort by itself.

All three stay listed in `docs/new-capabilities-plan-2026-10-04.md`
under Tier L; this document captures the technical spike notes.
