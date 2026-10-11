# VLM Lane — plan (2026-09-29)

Extend the browser lane to image → text (VLM) inference through
llama.cpp's `libmtmd` multimodal API + a small vision projector
(mmproj.gguf) shipped alongside a text-only LLM (e.g. SmolVLM,
Moondream, LLaVA-Phi).

## Target models

* **SmolVLM-256M-Instruct** — smallest live-in-GGUF VLM.  Text
  model ~150 MB Q8, mmproj ~100 MB.  Fits in browser memory.
* SmolVLM-500M — bigger, better quality.
* Moondream2 — 1.9B, higher quality but ~2 GB combined.

Start with SmolVLM-256M for the first-cut wiring.

## Existing infrastructure

* `libmtmd` C API lives at
  `~/git/llama-cpp-rs/llama-cpp-sys-2/llama.cpp/tools/mtmd/`.
  All vendor deps (stb_image, miniaudio, xxhash) are bundled
  under `vendor/`.
* Streaming generate loop already runs (from the previous work
  — `run-llm-generate-start` / `run-llm-generate-poll` /
  `run-llm-generate-cancel`).
* `wasmos:image` provides image preprocessing on the host side
  for LiteRT/ONNX guests.  Not needed for mtmd — libmtmd accepts
  raw RGB and does its own preprocessing.

## Phases

### Phase A — libmtmd under wasi-sdk (this session)

`tools/mtmd/CMakeLists.txt` gates on `LLAMA_BUILD_TOOLS=ON`.
Turning that on pulls in every other tool (llama-bench, imatrix,
etc.) which either link exec-only APIs or spawn subprocesses
neither wasi-sdk supports.  Two options:

1. Patch `tools/CMakeLists.txt` to gate mtmd on its own switch
   (e.g. `LLAMA_MTMD`).  Simplest, but a fork modification.
2. Compile mtmd's sources directly from `spike-d1-full.sh` (like
   we do for `llama_wrapper.cpp` today).  Higher LOC but no fork
   change.

Prefer option 1.  Verify libmtmd.a builds under wasi-sdk clean.

### Phase B — WIT + C shim

New verbs on `cognition:webgpu-shim/backend@0.1.0`:

```wit
run-vlm-generate-start: func(
    prompt: string,          // e.g. "What is in this image? <__media__>"
    image-rgb: list<u8>,     // width * height * 3 bytes, RGB
    image-w: u32,
    image-h: u32,
    max-tokens: u32,
) -> bool;
```

Poll + cancel reuse the existing text-only streaming verbs
(session state is single-active per shim).

C++ wrapper `cognition_vlm_generate_start`:

```cpp
extern "C" int32_t cognition_vlm_generate_start(
    const char * text_gguf_path,     // e.g. /models/vlm-text.gguf
    const char * mmproj_gguf_path,   // e.g. /models/vlm-mmproj.gguf
    const char * prompt,
    const unsigned char * image_rgb,
    int32_t image_w, int32_t image_h,
    int32_t max_tokens);
```

Follows `mtmd-cli.cpp`'s reference flow: llama_model_load →
llama_init_from_model → mtmd_init_from_file → mtmd_bitmap_init →
mtmd_tokenize → decode chunks (mtmd_encode_chunk +
mtmd_get_output_embd for image; llama_decode for text).

### Phase C — JS driver + panel

* `web/src/adopt/vlm-webgpu.js` — sibling of `llama-webgpu.js`.
  Two-file model provisioning (text + mmproj) via xet cache.
* `web/src/VlmWebGpuRuntimePanel.jsx` — new panel with image
  file picker + prompt textarea + Generate/Stop buttons.  Uses
  `<canvas>` to decode the picked image into RGB bytes for the
  WIT boundary.
* App.jsx adds a new tab entry.

### Phase D — Tests

* `web/test/vlm-webgpu-generate.headless.mjs` — pass a small
  test image (bundled fixture) + prompt, assert non-empty
  coherent completion.
* Playwright test — upload image file, click Generate, assert
  completion.

## Risks

* **Two-file model provisioning**: xet-model-fetch supports
  multi-artifact today; wire two artifacts.  ✅ landed Phase C.3.
* **wasi-sdk 33 threading**: mtmd links `Threads::Threads` —
  probably a no-op link under wasi-sdk without pthread, but
  may need `-D CMAKE_THREAD_LIBS_INIT=""`.  ✅ builds clean via
  the `LLAMA_BUILD_MTMD_ONLY` gate — omits audio/helper sources
  that pull in pthread scheduler APIs.
* **Model sizes**: SmolVLM-256M's text.gguf 175 MB + mmproj
  99 MB.  Both need OPFS caching.  Chromium OPFS limits are
  typically 10% of disk, so no practical concern.
* **Image dimension constraints**: SmolVLM uses SigLIP encoder
  with fixed 512×512 input; the panel needs to resize.  Trivial
  via canvas (`createImageBitmap` + center-crop-cover) —
  landed Phase C.2.

## Phase D status (2026-09-29) — LIVE

End-to-end VLM inference through WebGPU under wasi-sdk 33 works.
Headless test `web/test/vlm-webgpu-generate.headless.mjs` passes:

    [vlm-webgpu.headless] output = "The newspaper contains an
      article that talks about astronauts on the moon.  The article
      is titled \"STARWORD:"
    [vlm-webgpu.headless] wall = 140092 ms
    ✔ vlm-webgpu: SmolVLM-256M image → text end-to-end

Fixes shipped this pass:

  * **libmtmd fstream trap (clip.cpp)** — wasi-sdk 33's
    `std::ifstream::read` traps on near-EOF reads: the second
    fread refill returns 0 bytes and something in
    libc++/wasi-libc trips an `unreachable`.  Bypass on wasi by
    opening a companion fd via `::open()` + `::pread()` for the
    tensor-payload loop.  Path is `#if defined(__wasi__)`-gated
    so native builds are unchanged.
  * **mtmd_input_text.text_len** — the shim was passing
    `text_len=0` (a stale "deprecated, C-string" assumption).
    libmtmd's tokenizer uses `input_text.assign(text, text_len)`,
    so 0 wipes the prompt and reports 0 media markers.  Fixed
    by `std::strlen(prompt)` + `parse_special=true`.

Phase D closes the arc.  Substrate (Phase A) + WIT/C shim
(Phase B) + JS driver + panel (Phase C) + end-to-end test
(Phase D) all landed.
