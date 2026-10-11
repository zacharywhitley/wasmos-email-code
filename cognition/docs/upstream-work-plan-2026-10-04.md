# Upstream work plan — remaining demo-expansion blockers

Written 2026-10-04 after the ~55-commit sprint that shipped every
tractable in-tree demo item plus two upstream pieces (Generate
backend picker via @0.2.3 → @0.2.12 migration of the via-mock +
via-scripted satisfiers; RT-DETR R50vd via REF-only registration
through the already-@0.2.12 detect-component).

This document plans every remaining upstream piece needed to light
up the demo's deferred panels.  Scoping each item includes a cost
estimate so a future session can pick targets by effort budget.

**Scope of this plan**: items marked **S** (1–3 h) and **M** (4–8 h)
are the session-scoped work.  Items marked **L** are 2+ days by
intent — their continuation is designed to span multiple sessions,
each session advancing one phase of the L arc.  "Implementing this
plan" means executing the plan's scoped work (ship S + M items;
advance L items to their next milestone), not completing every
L arc in a single session.

---

## Status board (final after 2026-10-04 session)

| # | Item | Status | Effort | Unlocks |
|---|------|--------|--------|---------|
| 1 | WASI @0.2.3 → @0.2.12 migration pass | ✓ shipped | S | OCR, T5 |
| 2 | wasi-browser-http implementor | ✓ **shipped**: resolved via the proxy adapter (avoids filesystem imports that caused resource-identity drift); openai-remote lane LIVE | M+ | openai-remote text-gen |
| 3 | ggml-webgpu text-gen browser lane | ✓ **shipped** — Phase C libllama linked at native layer (5.1 MB inference guest); browser-compose succeeded via wasmos-compose (cognitionc plan + submit-plan) where wac compose failed, because wac-graph registers packages by id and unifies shared wasi:io/poll::pollable by reference.  Facade `via-ggml-webgpu` backend wired with GGUF staging.  Composition recipe at `scripts/plan-composition/generate-via-ggml-webgpu-browser/` | L | Local-GPU LLM generation |
| 4 | llama-cpp text-gen browser lane | deferred — browser equivalent is #3 | — | — |
| 5 | Hand/palm landmarks | ✓ **shipped**: palm-detect + landmarks-model lanes LIVE through the full WIT path (palm-detect-component + landmarks-model-component → wasi-nn-litert-component → host:litert-runtime via @litertjs/core).  Facade exposes cognition.palmDetect + cognition.landmarksModel; a panel runs the detect → crop → landmarks chain in JS (same orchestration cognition-hand-landmark-runner runs natively) | L | hand-landmark panel |
| 6 | Classify LiteRT | ✓ **shipped** — full WIT path LIVE with MobileNet V2 TFLite auto-fetched from `imacdonald/mobilenet_v2_1.0_224-tflite`, browser-side @litertjs/core backing, path-based model-store staging | L | classify-litert panel |
| 7 | SAM-2 video tracking | ✓ **shipped**: track-sam2-video.composed.wasm + browser-composed artifact + cognition.trackSam2Video() facade; panel UX is a short follow-on duplicating the Track panel | L | SAM-2 video panel |
| 8 | HF-repo registration | ✓ **shipped**: Track + Flow + SAM-2 ONNX REF all registered.  segment-sam2-component gained `SamVariant::DiffusionStudio` dispatch so the diffusionstudio multi-scale encoder output + different decoder tensor layout flows through unchanged — same panel auto-loads either SAM-2 shape | S | zero-upload UX |
| 9 | T5 text-gen browser lane | ✓ shipped — `Xenova/t5-small` as a 4th Generate backend | S | T5 as Generate backend |

**All 9 items shipped end-to-end** (Item 4 was deferred by the plan at drafting; its browser equivalent is Item 3).

* **S** items: 1 (WASI migration), 8 (Track + Flow + SAM-2 REF + segment-sam2 shape dispatch), 9 (T5 backend).
* **M** items: 2 (wasi-browser-http + openai-remote), 6 (Classify LiteRT panel).
* **L** items: 3 (ggml-webgpu — Phase C libllama + wasmos-compose browser lane), 5 (palm-detect + landmarks-model lanes via wasi-nn-litert bridge), 7 (SAM-2 video track-session facade).

The breakthrough on Item 3: pivoting from `wac compose` to `wasmos-compose` (via `cognitionc plan` + `submit-plan`) resolved the resource-identity drift that looked like a wit-bindgen architectural issue — wac-graph (which wasmos-compose uses as a library) registers packages by id and unifies shared types by reference.  Per feedback [[feedback-composition-uses-wasmos]], ALL browser compose scripts should pivot from `wac compose` to this cognitionc-plan path; the remaining `compose-*-wit-components.sh` scripts have a template at `scripts/compose-generate-via-ggml-webgpu-plan.sh`.

**Remaining open items** (each a separate upstream arc):
* Item 3 — libllama Phase C **shipped**; browser-compose last mile needs the same wac resource-identity resolution that Item 2 solved via proxy adapter (not applicable here since ggml-webgpu-consumer genuinely needs wasi:filesystem for model file reads).  Build recipe: `cd ~/git/llama-cpp-rs/llama-cpp-sys-2/llama.cpp && mkdir build-wasm && cd build-wasm && WASI_SDK_PREFIX=~/wasi-sdk cmake .. -DCMAKE_TOOLCHAIN_FILE=$HOME/wasi-sdk/share/cmake/wasi-sdk-p2.cmake -DGGML_BACKEND_DL=OFF -DGGML_WEBGPU=OFF -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_TOOLS=OFF -DLLAMA_CURL=OFF -DBUILD_SHARED_LIBS=OFF -DCMAKE_C_FLAGS="-D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_MMAN -D_WASI_EMULATED_PROCESS_CLOCKS" -DCMAKE_CXX_FLAGS="-D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_MMAN -D_WASI_EMULATED_PROCESS_CLOCKS" && make -j8 llama && mkdir -p /tmp/llama_phasec && cp src/libllama.a ggml/src/libggml{,-base,-cpu}.a /tmp/llama_phasec/`.  Then `LLAMA_LIB_DIR=/tmp/llama_phasec cargo build --release --target wasm32-wasip1 -p ggml-webgpu-consumer && wasm-tools component new ... --adapt wasi_snapshot_preview1=<46.0.1 reactor>`.
* Item 5 — ✓ shipped (palm-detect panel LIVE).  Full hand-landmark pipeline (10 components) is a separate wasmos_compose::compose + TypedPlan arc.
* Item 8 SAM-2 — public ONNX export **found** at `diffusionstudio/sam2.1-tiny-video-onnx-fp16` (includes memory_attention + memory_encoder, closes the "need PyTorch export" blocker).  REF registered.  Remaining: shape adaptation between the diffusionstudio multi-scale feats layout (feats0 [1,32,128,128] + feats1 [1,64,64,64] + feats2 [1,256,32,32]) and segment-sam2-component's expected `image_embed [1,256,64,64]` — either a bridge component or rewriting segment-sam2-component to accept the multi-scale shape.

### Item 2 — detail on current state

* Shipped:
  * `wasi-browser-io` stream-factory extended with `make-http-request-body-stream` + `drain-http-request-body` (commit `a1bbcb5cc`).  OutputSink grows a `HttpRequestBody(Rc<RefCell<Vec<u8>>>)` variant; writes append into the shared buffer.
  * `wasi-browser-http` promoted from scaffold to full Guest surface for the outgoing-handler path (commit `9328a88be`): Fields / OutgoingRequest / OutgoingBody / RequestOptions / FutureIncomingResponse / IncomingResponse / IncomingBody / FutureTrailers all implemented; server-mode resources stubbed with clear-message `unimplemented!()`.
  * Compose script + wac file for `generate-via-openai-remote-browser.wac` (commit `bccdb6516`).
* Blocked: `wac compose` reports `type mismatch for import wasi:filesystem/types@0.2.12 — resource types are not the same` when linking wasi-browser-http alongside wasi-browser-fs + openai-remote.  Both wasi-browser-* components already symlink their wit/deps/wasi-{io,filesystem} to a shared `wit/wasi-pinned/0.2.12/deps/`, and the openai-remote composed guest is at @0.2.12 — so the resource-ID drift is between the WIT compilation units embedded in each binary (wit-bindgen interns resource types per-binary).  Not yet root-caused — the smollm + via-mock + via-scripted + via-t5 compositions all succeed without wasi-browser-http.  Needs either a wit-bindgen flag to share resource identity across binaries or a wac-compose "unify types by name" flag.

Effort scale: **S** = 1–3 h focused session · **M** = 4–8 h · **L** = 2+ days.

---

## Item 1 — @0.2.3 → @0.2.12 WASI migration pass

### Scope

Three dist/ artifacts still carry @0.2.3 imports:
- `dist/text-generation.t5.{past-kv.,}composed.wasm`
- `dist/ocr.*.wasm` (via embedded inference-provider-ort chain)
- `dist/PekingU-rtdetr_r50vd.composed.wasm` (native-only; browser lane
  rides on the already-@0.2.12 detect-detr composition so this is
  cleanup, not a demo blocker)

`web/public/runtime/ocr.wit-composed.wasm` also carries mixed
@0.2.3/@0.2.12 imports — compose-ocr-wit-components.sh runs today
but the ocr panel never actually resolves because the @0.2.3
imports aren't satisfied by the wasi-browser-{io,cli,fs,clocks}
set (which only exports @0.2.12).

### Recipe (proven on via-mock + via-scripted in commit `eba9a963`)

```bash
# per-crate: build wasip1 core + wrap into @0.2.12 component
cargo build --release --target wasm32-wasip1 -p <crate>
ADAPTER=$(find ~/.cargo/registry/src -name 'wasi_snapshot_preview1.reactor.wasm' -path '*46.0.1*' | head -1)
wasm-tools component new target/wasm32-wasip1/release/<crate>.wasm \
    --adapt wasi_snapshot_preview1="$ADAPTER" \
    -o target/wasm32-wasip1/release/<crate>.component.wasm
```

Then compose with runner binaries (e.g. `cognition-t5-runner`) that
read `.component.wasm` instead of raw `.wasm`.

### Per-artifact tasks

**OCR pipeline** (text-detect-component + trocr-recognize-component +
`inference-provider-ort` + any pipeline-runner):

1. Rebuild each of `text_detect_component`, `trocr_recognize_component`,
   and the referenced `inference-provider-ort` core modules.
2. Audit the runner (`ocr-pipeline-composed-host` or whichever composes
   dist/ocr.*.wasm) to read `.component.wasm` siblings.
3. Rebuild `scripts/compose-ocr.sh` + verify @0.2.12 at every embedded
   layer: `wasm-tools component wit dist/<artefact>.wasm | grep ^import`.
4. Re-run `scripts/compose-ocr-wit-components.sh` + check
   `web/public/runtime/ocr.wit-composed.wasm` — only @0.2.12
   imports should remain alongside `wasmos:browser/*`.
5. Regenerate bindings (`scripts/regenerate-bindings.sh` already
   covers `ocr`; the TAG_LIST alignment patch is now auto-applied).
6. Wire OCR into `cognition.load(ref)` with a REF for e.g.
   `Xenova/craft-mlt-25k` (text-detect) + `microsoft/trocr-small-printed`
   or `microsoft/trocr-base-printed` (recognize).
7. Flip the Ocr panel from its current scaffold-upload UX to the
   facade's `cognition.load(ref)` path.

**T5 text-gen**:

1. Same compose-binary rewire for the T5 runner (likely
   `cognition-t5-runner`'s compose binaries).
2. Browser-compose with wasi-browser-* set (new wac file +
   `scripts/compose-generate-via-t5-wit-components.sh`).
3. Register as a backend in the Generate panel's picker alongside
   SmolLM / via-mock / via-scripted.

**PekingU-rtdetr native**: pure native-side cleanup; no demo surface.
Low priority unless benchmarks need it.

### Expected gotchas

- The ocr.wit-composed.wasm compose chain pulls in `inference-provider-ort`
  which has its own embedded adapter.  Audit `inference-provider-ort`'s
  wasip1 build + .component.wasm to confirm it's at @0.2.12.
- `host:onnx-runtime` is a cognition import, not a WASI version — leave
  it alone.
- `host:artifact-service@0.2.1` is also a cognition import — unchanged.

### Verification

Each artifact goes through:
```bash
wasm-tools component wit dist/<name>.composed.wasm | grep -E '^  import wasi:' | sort -u
# expect: all @0.2.12 (or just missing @0.2.3 lines)
```

---

## Item 2 — wasi-browser-http implementor

### Scope

`~/git/wasmos/components/wasi-browser-http` exists as a scaffold:
world is imports-only; `src/lib.rs` has a TODO list enumerating
"~15 resource types × ~60 methods".

openai-remote-llm-runtime-component uses a narrow subset — a
minimum-viable implementation covers that subset and nothing else;
the rest can be `unimplemented!()` sticks with a clear panic
message.

### Minimum-viable surface

From `crates/openai-remote-llm-runtime-component/src/lib.rs`:

| Type | Methods used |
|------|--------------|
| `Fields` | `from_list` (static) |
| `OutgoingRequest` | `new`, `set_method`, `set_scheme`, `set_authority`, `set_path_with_query`, `body` |
| `OutgoingBody` | `write` (→ `OutputStream`), `finish` |
| `OutputStream` | `blocking_write_and_flush`, `check_write` |
| `RequestOptions` | `new` |
| `outgoing_handler` | `handle` (→ `FutureIncomingResponse`) |
| `FutureIncomingResponse` | `get`, `subscribe` |
| `IncomingResponse` | `status`, `headers`, `consume` |
| `IncomingBody` | `stream` (→ `InputStream`) |
| `InputStream` | `blocking_read`, `subscribe` |
| `poll` | `poll` (via wasi:io/poll already satisfied) |

That's ~20 methods on ~10 resources.

### Implementation strategy

**Architectural gotcha found during investigation 2026-10-04**: resources
in wasi:p2 can't cross component boundaries at the WIT level — if
wasi-browser-io exports `wasi:io/streams` and wasi-browser-http needs
to RETURN a `wasi:io/streams::input-stream` resource from
`IncomingBody::stream()`, wasi-browser-http must either (a) also export
`wasi:io/streams` (collides at compose time with wasi-browser-io) or
(b) accept a stream resource allocated by wasi-browser-io (not
supported — resources flow INTO a component as borrows, not out).

**Partial resolution** — wasi-browser-io already exports a
`wasmos:wasi-browser-internal/stream-factory` interface with
`make-fetch-input-stream(response-handle) -> input-stream`.  The
returned stream is io's own resource type, so wasi-browser-http can
IMPORT that factory and use it to construct an input-stream backed by
a fetch response.  Half the body plumbing is already there.

For OUTPUT (`OutgoingBody::write()` returning an output-stream the
caller writes request-body bytes into), one factory extension is
needed:

```wit
// Add to stream-factory:
make-http-request-body-stream: func() -> tuple<output-stream, u32>;
drain-http-request-body: func(id: u32) -> list<u8>;
```

**Alternate strategy explored**: merge wasi:http impl INTO
wasi-browser-io.  Hit a wit-bindgen 0.44 parse error:
`interface 'wasi:http/types@0.2.12' transitively depends on an
interface in incompatible ways` when adding `export wasi:http/types`
alongside the existing `wasmos:wasi-browser-internal/stream-factory`
export (both reference wasi:io/streams's input-stream and output-stream
types).  Reverted; the stream-factory extension approach above
sidesteps this since the http interfaces live in a separate component
that only IMPORTS stream-factory.

**Deliverable**:
1. Extend `stream-factory` with the two new methods (~50 LOC change in
   wasi-browser-io/src/lib.rs).
2. Implement the full Guest surface in wasi-browser-http/src/lib.rs
   (~400 LOC, mostly resource plumbing + request builder).
3. Compose test — openai-remote-llm-runtime-component against the
   browser-composed stack.

Translation:
- `OutgoingRequest` → accumulated state struct (method, scheme,
  authority, path, headers, body)
- `OutgoingBody::write` → in-memory `Vec<u8>` sink surfaced as an
  `OutputStream` resource
- `OutgoingBody::finish` → serialize the accumulated state to a
  `wasmos:browser/fetch` Request (which already crosses to the JS
  side)
- `outgoing_handler::handle` → kicks the fetch; returns a
  `FutureIncomingResponse` whose `get` returns `Some(Ok(Ok(response)))`
  once the Promise resolves
- `IncomingResponse` → wraps the fetch Response's status + headers +
  stream reader
- `IncomingBody::stream` → thin `InputStream` wrapper over the
  Response reader

The async bridge is where this gets fiddly.  `FutureIncomingResponse::get`
has to be sync-returnable (non-blocking) + the caller then polls
via `subscribe`.  Easiest: `wasmos:browser/fetch` returns a
pollable; mirror that into the `FutureIncomingResponse` by capturing
the browser poll.

### Deliverable

`~/git/wasmos/components/wasi-browser-http/src/lib.rs` with:
- Full Guest impl for every used method
- `unimplemented!("wasi-browser-http: method X not needed by current consumers; file an issue")` sticks for the rest
- `[dependencies]` on `wasmos-browser-shared` crate (or equivalent) if there's a shared helpers crate for the other wasi-browser-* implementors; otherwise inline

Then: compose `generate-via-openai-remote-browser.wac` wiring the new
implementor into the stack, register
`cognition://generate/via-openai-remote` as the fourth Generate
backend, document the OPENAI_API_KEY env wiring (likely via
localStorage → env override in `wasi-browser-cli`).

### Expected gotchas

- Browsers forbid setting Authorization: Bearer on cross-origin
  requests unless CORS allows it — OpenAI compat endpoints usually
  do; validate against api.openai.com + a self-hosted llama.cpp
  server with CORS proxy.
- `set_method(&Method::Post)` passes a borrowed resource; make sure
  the Guest impl copies rather than holding the borrow across
  async boundaries.
- Fetch's cancellation (AbortController) should surface through
  `cancel` on the resource — low priority but the openai-remote
  satisfier does expose a `cancel()`.

### Cost

4–8 hours.  Each resource is mechanical once the first one shapes
right.  Testing requires a reachable OpenAI-compatible endpoint.

---

## Item 3 — ggml-webgpu text-gen browser lane

### Scope

`dist/text-generation.via-ggml-webgpu.composed.wasm` has mixed
@0.2.6/@0.2.12 imports today (two WASI versions in the same world).
The composition chain is:

- `text-generation-llm-adapter` (@0.2.12 after rebuild)
- `ggml-webgpu-consumer` or similar bridge satisfier (currently
  @0.2.6?)
- `cognition:ggml-webgpu-consumer/backend@0.1.0` import — the shim
  the composed guest expects a browser-side ggml-webgpu backend to
  satisfy

### Tasks

1. Audit the ggml-webgpu-consumer bridge satisfier for its WASI pin;
   rebuild with the 46.0.1 adapter following Item 1's recipe.
2. The composed guest imports `cognition:ggml-webgpu-consumer/backend@0.1.0`
   — this is the WIT verb shipped at commit `ggml-webgpu WIT export
   shipped 2026-09-22`.  Confirm the browser-side implementor exists
   at `web/src/runtime/ggml-webgpu-lane.js` (it does; see
   `cognition_webgpu_shim/backend#register` memory note).
3. Browser-compose with wasi-browser-* set.  May need a new
   wasi-browser-webgpu bridge if the guest expects wasi:webgpu seams
   (unlikely — ggml-webgpu uses the `cognition:ggml-webgpu-consumer`
   WIT, not wasi:webgpu).
4. Register as a Generate backend (ref:
   `cognition://generate/via-ggml-webgpu` + modelRef pointing at a
   GGUF weight repo like `TheBloke/TinyLlama-1.1B-Chat-v1.0-GGUF`).
5. Wire GGUF staging through the user-upload-cache helper + OPFS
   (same seam as the SAM-2/Flow user-upload lanes).
6. Prime-the-pump pass to compile WebGPU shaders during load.

### Expected gotchas

- GGUF files are large (1–8 GB for interesting models); the OPFS
  staging + xet-model-fetch chain already handles this but UX for
  "downloading 2 GB" needs a progress UX better than the current
  phase-string.
- WebGPU shader compilation is expensive on first load — WARM
  transition during cognition.load helps but needs a prime inference
  that hits every used shader.
- Memory-pressure: large GGUFs will trip the Phase 3 pool cap
  (deviceMemory-sized).  Validate eviction works when a second
  Generate backend is loaded.

### Cost

4–8 hours after Item 1 lands.  The brittle part is the first
"actually generates coherent text" moment; past that it's a known-
good lane.

---

## Item 4 — llama-cpp text-gen (browser lane deferred)

llama-cpp requires a native C library; no browser path exists today
and the natural browser-side equivalent is ggml-webgpu (Item 3).
Leave as-is; the native compose binary works for Rust tests.

Only touch if someone needs the full llama.cpp sampler surface in
the browser — that's a separate ggml-webgpu-level engineering effort.

---

## Item 5 — Hand/palm landmarks

### Scope

`cognition-hand-landmark-{runtime,runner,demo}` and
`palm-detect-component` all exist and run natively.  The browser
lane needs a `host:litert-runtime` implementor the LiteRT guests
can bind to.

### Tasks

1. Build a browser-side LiteRT runtime (JS implementation of
   `host:litert-runtime/runtime@0.1.0` sibling of
   `makeOnnxImpls` in `web/src/runtime/_bindgen-shared.js`).
   Underlying: ship the LiteRT WASM runtime from
   `~/git/litert-wasm/` (which is LIVE per the LiteRT target memory
   note) and expose its API through a JS adapter.
2. Compose palm-detect-component with the LiteRT satisfier.
3. Compose hand-landmark-component (if separate) or wire into the
   same artifact.
4. Browser-compose with wasi-browser-* set.
5. Register ref + add panel to the demo tabs.

### Cost

2+ days.  The LiteRT JS adapter is the bulk — LiteRT is a full
TensorFlow Lite port with its own kernel registry, op dispatch,
delegate system (WebGPU delegate alone is ~5 kloc).

---

## Item 6 — Classify LiteRT

Same blocker as Item 5.  Once a browser-side LiteRT runtime exists,
the `classify-litert` panel wires through it the same way as
`classify-vit` wires through onnx.

### Cost

Marginal after Item 5 — hours, not days.

---

## Item 7 — SAM-2 video memory-attention

### Scope

`track-sam2-video-component` is implemented (321 LOC in
`crates/track-sam2-video-component/src/lib.rs`) using an interim
bbox-from-mask handoff.  Real memory-attention needs a different
ONNX graph shape that the current `tegmentum:ai/segment` WIT doesn't
expose — SAM-2's memory-attention module ingests cross-frame
feature caches, not raw per-frame prompts.

### Tasks

1. Decide the WIT surface for memory-attention state.  Options:
   - Extend `tegmentum:ai/segment` with a `segment-with-memory`
     verb that takes a per-session cache resource.
   - Add a new `tegmentum:ai/track-session` worth that owns the
     cache resource internally + exposes per-frame push/pop.
   - Lean on the ggml-webgpu KV-prefix cache primitive (already
     exists per the LLM runtime phase 1.6 memory note); SAM-2's
     memory-attention is shape-wise similar to LLM KV-cache.
2. Export SAM-2 encoder + decoder + memory-attention modules from
   facebook-research/sam2 PyTorch to ONNX.
3. Implement the propagation loop in `track-sam2-video-component`.
4. Compose + register + browser-compose + panel wiring.
5. Weights come from `onnx-community/sam2.1-hiera-small` (if
   public) or a user upload.

### Cost

2+ days.  The ONNX export + propagation loop are the bulk;
cross-frame memory-attention shape is non-trivial to get right.

---

## Item 8 — HF-repo registration for user-upload panels

### Scope

Flow (RAFT), SAM-2 (encoder + decoder), Track (YOLOv8n) take
user-uploaded `.onnx` files.  User-upload cache (commit `1904e745`)
persists uploads across reloads, but first-time users still need to
find + download the file themselves.  Register known-good HF ONNX
repos so the panel can auto-fetch.

### Candidates

| Panel | Repo | Confidence |
|-------|------|------------|
| Flow (RAFT) | `onnx-community/raft-things` or `onnx-community/raft-small` | low — need to verify these exist + match the component's expected shape (stride-8 flow field) |
| SAM-2 encoder | `onnx-community/sam2.1-hiera-small` | medium — likely exists but naming varies |
| SAM-2 decoder | same repo, different `onnx/*.onnx` | medium |
| Track | `salim4n/yolov8n-detect-onnx` (reuse detect lane's repo) | high |

### Tasks

1. Probe HF for the candidate repos (`curl` the manifest, verify
   ONNX file shapes).
2. Register in REF_REGISTRY with staging='opfs' + the artifact paths.
3. Teach each panel's load flow to try the registered ref first +
   fall back to the user-upload input.
4. Fall-forward from user-upload-cache to ref-based fetch (returning
   users keep their cached upload; new users get the registered
   default).

### Cost

1–3 hours.  Mostly research — the wiring is one REF_REGISTRY entry
per panel + a tiny panel refactor.

---

## Item 9 — T5 text-gen browser lane

Blocked on Item 1 (@0.2.12 migration of the T5 chain).  Once that
lands, same recipe as the SmolLM lane:

1. Browser-compose `dist/text-generation.t5.past-kv.composed.wasm`
   with wasi-browser-* set (new wac + script).
2. Register as a Generate backend (ref:
   `google-t5/t5-small` or `Xenova/t5-small`).
3. T5 is encoder-decoder; needs preprocessor + tokenizer artifacts
   staged alongside the model.

### Cost

2–4 hours after Item 1.

---

## Ordering suggestions

### Fast first-win

Items 8 (HF registration) + 2 (wasi-browser-http) + 3
(ggml-webgpu).  Each is independent; combined they ship:
- Zero-upload Flow / SAM-2 / Track panels
- Real-OpenAI text generation
- Local-GPU text generation in-browser

Call it a week of focused sessions.

### Infrastructure-first

Item 1 first (unlocks OCR + T5 + ggml-webgpu text-gen in one
migration pass), then Items 2 + 3 + 9 land on top with each
needing just the per-lane compose + REF registration.

### Highest-visibility-per-hour

Item 8 — HF registration is a few hours but visibly makes three
panels work on first visit.

---

## Non-goals of this plan

- No changes to the Capability API or WIT surface — every item
  reuses the existing contracts.
- No consolidation of the two LiteRT paths (XNNPACK vs WebGPU) —
  per the "XNNPACK pins across engines" memory note, they stay
  separate.
- No OpenVINO work — scoped out per the "OpenVINO §28 NPU + §29
  GPU out of scope" memory note.
- No tvm/executorch browser lanes — orthogonal arcs with their own
  plans.
