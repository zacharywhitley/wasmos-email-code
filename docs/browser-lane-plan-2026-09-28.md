# Browser Lane Plan — running `ggml-webgpu.component.wasm` in a browser tab

**Author:** substrate-closure follow-up
**Captured:** 2026-09-28
**Baseline:** cognition@d8ac14f3 — `backend.run-llm-generate('hello')`
returns `" world in c++"` under `browser-webgpu-host` (native
wasmtime).

## Goal

Take the same composed component that today runs under
`browser-webgpu-host` (wasmtime + wgpu 26) and run it in a real
browser tab, satisfying `browser:webgpu@0.9.0` imports against
`navigator.gpu`.  The tab loads a GGUF, calls `run-llm-generate`,
displays the streamed / batched output.  No engine changes — the
same wasm ships to both native and browser.

## What already exists

Full checkout survey done 2026-09-28.  In-tree scaffolding:

- `web/src/runtime/webgpu-host-impl.js` — a JavaScript
  `browser:webgpu@0.9.0` satisfier.  Predates today's substrate
  closure; needs a delta-audit against `browser-webgpu-host/src/
  impls/resources.rs` (the authoritative reference impl).
- `web/src/runtime/webgpu-transpile-bridge.js` — a WGSL-transpile
  helper.
- `web/test/ggml-webgpu-load-smoke.mjs` — Node-based smoke that
  loads the component through `node:wasi` + the JS webgpu satisfier.
  Documented as HANGING on the first async op (JSPI dependency).
- `web/test/_webgpu-shim.mjs` — shim helpers.
- `web/test/webgpu-host-impl.test.mjs` — a small regression test.
- `web/adopt/…` — NOT present as a dir; the JS satisfiers live
  under `web/src/runtime/` today.  Consolidating under `web/adopt/`
  may be a rename step.

Also relevant:

- **Xet-wasm cache is LIVE** — `xet-model-fetch` pulls HF-hosted
  GGUFs into OPFS.  Memory: `web_adopt_xet_cache_live.md`.
- **wasmos-browser per-boot registry** — use
  `boot.driver.registerRouter`.  Memory:
  `wasmos_browser_per_boot_registry.md`.
- **JSPI Chrome availability** — shipping since M123 (2024-04).
  Firefox: not shipping.  Ship Chrome-first.

## What's new since the last browser plan

The **multi-session roadmap** (`docs/multi-session-roadmap-2026-09-22.md`)
§1 Spike D2 was written when the substrate wasn't proven yet and
frames the browser lane as blocked on "wit-bindgen 0.44 JSPI code
gen".  Today's substrate closure changes the ordering:

1. The component **already runs** end-to-end under wasmtime — every
   async WebGPU op (adapter/device request, buffer map, submit-work-
   done) resolves synchronously through `browser-webgpu-host` because
   wgpu-native completes those synchronously behind
   `pollster::block_on`.
2. In the browser, `navigator.gpu.requestAdapter()` returns a Promise
   that JS cannot await synchronously.  Either:
   - **JSPI path** — Chrome's `WebAssembly.Suspending` API lets the
     JS satisfier suspend the wasm caller until the Promise resolves.
     Doesn't need wit-bindgen changes; needs the JS satisfier to
     wrap each async import in `WebAssembly.Suspending`.
   - **Async WIT refactor** — change WebGPU WIT verbs to return
     futures.  Bigger surgery; would let the component be Firefox-
     compatible.

**Recommendation: JSPI-first, Chrome-only landing.**  The whole
composed component's async surface is <20 verbs.  Manually
`WebAssembly.Suspending`-wrapping each is a day's work.  Firefox
lands whenever JSPI ships there.

## Phases

### Phase A — Environment survey (0.5 day)

**Goal:** know exactly what the current `web/src/runtime/
webgpu-host-impl.js` satisfies vs what the composed component
imports.

**Do:**
- `wasm-tools print /tmp/wgpu_smoke_full/wasm/ggml-webgpu.component.wasm
  | grep '(import '` — full import list.  Should cover 6 ext WIT
  packages + main.
- Diff against the JS satisfier's exported bindings — flag every
  gap.
- Confirm `web/src/runtime/webgpu-host-impl.js` targets `browser:
  webgpu@0.9.0` (matches shim WIT) — earlier work migrated 0.8→0.9
  across peers 2026-09-10.

**Deliverable:** a gap list — `docs/browser-lane-import-gap.md`.
Rows: import name, JS-side status (implemented / stub / missing).

### Phase B — JSPI-wrap the WebGPU JS satisfier (1 day)

**Goal:** every async import returns a `WebAssembly.Suspending`-
compatible value.

**Do:**
- Audit each async op in `browser-webgpu-host/src/impls/resources.rs`
  — anything that `pollster::block_on`s or awaits a wgpu future is
  async in JS too.  List: `request-adapter`, `request-device`,
  `queue.submit + on-submitted-work-done`, `buffer.map-async`,
  `create-compute-pipeline-async` (if used), `pop-error-scope`.
- Wrap each in the JS satisfier with `new WebAssembly.Suspending(...)`.
- Regenerate any wit-bindgen bindings the satisfier consumes — or
  add manual JSPI-suspending trampolines.
- Sanity test: `node --experimental-wasm-jspi web/test/
  ggml-webgpu-load-smoke.mjs` should now register the backend
  without hanging.

**Deliverable:** `web/src/runtime/webgpu-host-impl.js` updated;
Node smoke returns 0.  Regression covers the sync verbs too.

### Phase C — wasi:filesystem for GGUF via OPFS + Xet (0.5-1 day)

**Goal:** the tab can `open('/models/qwen.gguf')` and stream from
OPFS.

**Do:**
- Reuse `xet-model-fetch` to pull the GGUF into OPFS on first load.
  Same pattern as `embed-e5` / `gliner` already do.
- Wire `wasi:filesystem/{preopens, types}` to serve one preopen
  mapped at `/models`, backed by OPFS.  Existing patterns from
  `web/src/…` (embed lanes) as reference.
- Handle `path_open` + `fd_read` for large files (~415MB).
  Streaming reads, not full-load.

**Deliverable:** `web/adopt/wasi-fs-gguf.js` (or similar name).
Serves `/models/*.gguf` from OPFS.  Backed by Xet fetch on first
access.  Fallback: `?gguf=<URL>` query-string for CI / dev.

### Phase D — Base WASI satisfiers (0.5 day if adopt-lane covers it)

**Goal:** every `wasi:*` import our composed component needs is
satisfied.

Component imports (from D1-full output):
```
wasi:cli/{environment, exit, stdin, stdout, stderr, terminal-*}
wasi:clocks/{monotonic-clock, wall-clock}
wasi:filesystem/{preopens, types}  ← Phase C
wasi:io/{error, poll, streams}
wasi:random/insecure-seed
```

**Do:**
- Cross-reference with `wasmos-browser` adopt-lane — most of these
  are LIVE per memory: `wasi_http_browser_live.md`.
- Fill any gaps.  The stderr sink is where our `fprintf(stderr,
  ...)` diagnostics land — route to the JS `console.error`.
- Skip `wasi:filesystem` (Phase C handles it).

**Deliverable:** import surface fully satisfied.  Component
instantiates cleanly.

### Phase E — Driver + demo page (0.5 day)

**Goal:** a one-file demo tab that loads a GGUF, takes a prompt,
displays generated text.

**Do:**
- `web/apps/llama-webgpu-demo/index.html` — form: model URL,
  prompt, max-tokens.
- `web/apps/llama-webgpu-demo/main.js`:
  1. `await xet_fetch(...)` → GGUF in OPFS
  2. Instantiate the composed wasm through wasmos-browser
  3. `backend.register()`
  4. `backend.run-llm-generate(prompt)` → append to output DOM
- Wire the existing dev-server (`web/scripts/dev.sh` or similar).
- Reproducibility: single `npm run demo:llama` command.

**Deliverable:** a browser tab that returns real generated text.

### Phase F — Streaming generate (nice-to-have, 0.5 day)

**Goal:** `run-llm-generate-stream: func(prompt: string) ->
stream<string>` — token-by-token output.

**Do:**
- Add a new WIT verb to `crates/cognition-webgpu-c-shim/wit/
  world.wit`.
- Rust export writes tokens to a `wasi:io/streams` output-stream.
- JS side reads the stream, appends each chunk to the DOM.
- Rebuild the composed wasm.

**Deliverable:** streaming tokens visible as they generate.

## Success criteria

- **A/B/C/D/E:** browser tab in Chrome (JSPI-enabled) generates
  the same `" world in c++"` completion from `hello` prompt against
  TinyLlama-1.1B — matches native output byte-for-byte, or fails
  loudly with a diff.
- **F:** first token visible ≤ 500ms after `run-llm-generate-stream`
  invocation; subsequent tokens at CPU generate rate (~5-10 tok/s
  on M2 Max for TinyLlama).
- **All:** dev-server → `npm run demo:llama` → tab open → generate
  completes.  No global-installed tools beyond `node`, `npm`, and
  a JSPI-supporting Chrome.

## Risk register

- **JSPI availability**: Chrome M123+ required.  Reject at page
  load if `WebAssembly.Suspending` isn't defined; show a compat
  banner pointing to `chrome://flags`.
- **Model size + browser memory**: 1B model = ~1GB in wasm linear
  memory.  Chrome caps wasm memory at 4GB per instance — fits, but
  needs `Memory.grow` headroom.  Test a 415MB GGUF explicitly.
- **Stack size**: today's native fix is `-z stack-size=8388608`.
  Same flag applies to the browser build — the composed wasm
  doesn't care where it runs.
- **Async surface drift**: any new `browser:webgpu` verb that
  hits an async wgpu API needs a matching JS Suspending wrap.
  Phase A audit catches these; Phase B adds them.
- **OPFS quota**: 415MB GGUF may exceed default OPFS quota on
  cold browsers.  Xet cache lands on OPFS today per memory;
  quota-request UX may be needed.

## Ordering

**Straight-line schedule:** A → B → C → D → E → F.

**Total:** 2.5-3.5 days if the JS satisfier's existing shape is
close to what's needed, longer if Phase A reveals major gaps.

**Fastest path to a demo:** parallelize C + D against B once the
gap list is known.  The JSPI wrap (B) is the hard part; the rest
is glue.

## Non-goals

- **Firefox parity** — waits on JSPI or an async-WIT refactor.
- **Streaming through wasi:io/streams end-to-end from libllama** —
  Phase F is a wrapper-level stream (poll → next-token → yield).
  A future arc could push streaming into libllama's own generation
  loop, but that's not needed for the initial demo.
- **Model-swap UI** — the demo hardcodes one GGUF.  A future arc
  adds a model picker.
- **Prompt-template chat UI** — one-shot completion is enough
  for the demo.  Multi-turn chat is a follow-on.

## Reproducibility handoff

Once landed, README under `web/apps/llama-webgpu-demo/` must
carry:
1. Chrome M123+ (or `chrome://flags` for JSPI on M118-122).
2. `npm run demo:llama` — starts dev server + opens tab.
3. First page load fetches the GGUF (~15s on a fast connection);
   subsequent loads use the OPFS cache.
4. Prompt → generated tokens.  Expected TinyLlama output on
   `"hello"` prompt: begins with `" world"`.

## What this closes

- The last remaining Path D promise: **browser tab running Path D**.
  Substrate closure gives us the wasm; this plan wires it to a
  real GPUDevice + a real model on disk in the browser's storage.
- The multi-session roadmap §1 Spike D2 — obsoletes the JSPI-code-
  gen dependency (we use JSPI on the JS side, not the wit-bindgen
  side).
- Every downstream ML demo that wants WebGPU-accelerated inference
  gets the same substrate: swap the model in step 1, keep steps
  2-6 identical.
