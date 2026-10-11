# Browser-WASI WIT components — remaining work

Companion to [`browser-wasi-wit-components-plan-2026-10-01.md`](./browser-wasi-wit-components-plan-2026-10-01.md).

Rewritten 2026-10-01 after Phase 4.3 shipped and 4 more Phase 3.2
panels landed.  Scope narrowed: the critical path now has three
clusters, all with concrete session plans below.

## Current state (origin/main)

| Phase | Status |
|---|---|
| 0 WIT design | ☑ |
| 1 `@wasmos/browser-primitives` | ☑ |
| 2 six `wasi-browser-*` Rust components | ☑ |
| 3.1 pilot compose | ☑ |
| 3.2 panel migration (compose + instantiate) | ◐ 9 of 10 |
| 3.2 Cluster B wiring (real inference) | ◐ 4 of 9 panels fully wired |
| 3.3 capability promotion | ☑ |
| 3.4 deletions | ☐ gated |
| 4.1 xterm.js stdio | ☑ |
| 4.2 IndexedDB opfs | ☑ |
| 4.3 wasi-native sibling | ☑ Rust + JS seam + Node smoke |
| 4.4 WIT version-range | won't-fix |

Panels composed + instantiating through the WIT path today:
detect, segment, ocr, gliner-wit, embed-minilm-wit, embed-e5-wit,
embed-nomic-wit, classify-wit, speech-wit.

Panels running REAL inference end-to-end through the WIT path
(ORT router wired, Xet model fetch, warmup):
- gliner-wit (Session 1, commit 9f4038fb)
- embed-e5-wit, embed-nomic-wit, embed-minilm-wit (Session 2,
  commit d771cc42)

Still at the instantiate-only stage: detect, segment, ocr,
classify-wit, speech-wit.

## Remaining-work map

```
Cluster A  ggml-webgpu ecosystem           blocks  3.2.e, 3.2.f
Cluster B  WIT-pilot → main-panel switch   blocks  3.4 deletions
Cluster C  wasi-native compositions parity minor; deferred
```

Everything else is shipped or closed won't-fix.

---

## Cluster A — ggml-webgpu / wasi-libc ecosystem (blocks 3.2.e + 3.2.f)

### Diagnosis (frozen)

`dist/text-generation.via-ggml-webgpu.composed.wasm` and the VLM
counterpart embed `ggml-webgpu-consumer.wasm`, which is a C++
build targeting `wasm32-wasip2` with wasi-sdk-34 (needed for
C++ exceptions + libc++ features libllama uses).  wasm32-wasip2
pulls WASI imports from wasi-sdk's bundled wasi-libc, which
currently ships `wasi:*@0.2.6`.  No per-crate migration touches
this — it is one layer below the component model.

Verified in-session on 2026-10-01: cognition's
`text-generation-llm-adapter` rebuilds clean at @0.2.12 via
`componentize_crate` (wasip1 + manual adapter), but the C++
consumer sub-component cannot follow the same path.

### Resolution-path tree

Pick exactly one before starting Cluster A work:

**A1. Wait for upstream wasi-sdk @0.2.12.**  Zero in-tree work.
Track `WebAssembly/wasi-sdk` releases.  Watch for a release that
ships WASI @0.2.12 wasi-libc.  When it lands:
  1. Bump `WASI_SDK` default in all build scripts.
  2. Rebuild `libllama.a` + `libggml-*.a` + `libmtmd.a` against
     the new sysroot (`spike-d1-full.sh` already automates this).
  3. Rebuild `ggml-webgpu-consumer.wasm` + VLM consumer.
  4. Rerun `compose_via_ggml_webgpu` + the VLM compose.
  5. Follow the standard panel migration recipe for each
     (Cluster B steps 1-3).

Trigger: upstream wasi-sdk release notes.  Estimated effort when
unblocked: 1 session for both panels.

**A2. Local wasi-sdk fork.**  Larger surface — fork
`WebAssembly/wasi-sdk`, bump the wasi-libc submodule to the
WASI @0.2.12 drop, rebuild sysroot, publish to
`$HOME/.tegmentum/wsvm/35/` (parallel to the 34 install).
Downstream consequences:
  - All existing wasip2 workloads must retest against the new
    sysroot (ggml-webgpu D1 + D2 verification runs,
    executorch-webgpu smoke, Piper audio-wasm phase 6, LiteRT
    WebGPU adopt lane).
  - `wsvm-clang` wrapper + any PATH-pinned scripts need the
    35-release path threaded through.
  - `WASI_SDK` env defaults across the repo tree need updating.
Estimated effort: 1-2 sessions for the fork, 1 session for
regression verification, then Cluster B steps per panel.

**A3. Switch C++ link path to wasm32-wasip1.**  Rebuild libllama
+ libggml + libmtmd targeting `wasm32-wasip1`, apply the standard
`cargo build --target wasm32-wasip1` + `wasm-tools component new
--adapt` recipe to `ggml-webgpu-consumer`.  Risks:
  - **C++ exceptions:** libllama throws on GGUF-metadata lookup
    failures.  wasm32-wasip1 may not support `-fwasm-exceptions`;
    the fallback is EH-free rebuild which converts throws into
    aborts, trapping the host.  Mitigation: patch libllama to
    use `.find()` instead of `.at()` + non-panicking wgpu
    handler (memory
    [[ggml-webgpu-gguf-substrate-closure-2026-09-28]] already
    documents this mitigation for a different EH blocker).
  - **libc++ features:** `std::filesystem`, `std::thread`, etc.
    may compile but trap at runtime on wasip1.  Audit each
    libllama + libmtmd use site.
  - **Rebuild cadence:** `ggml-webgpu-consumer.wasm` becomes a
    second build artifact kept in sync with the wasip2 one;
    adopt-wasm consumers of the wasip2 output stay on it until
    full migration.

Estimated effort: 2-3 sessions (libllama audit + wasip1 rebuild
+ regression testing).

### Recommended: A1

A1 is zero-cost today — the resolution lives in another project's
release cadence.  A2 and A3 both buy independence but cost
significant engineering.  Flip to A2 or A3 only when there is a
dated reason to need @0.2.12 wasi-libc on wasm32-wasip2 before
upstream ships it.

### Panel-specific follow-up (once Cluster A clears)

For both llama-webgpu and vlm, after the wasm32-wasip2 WASI
version is @0.2.12:

1. Rebuild `ggml-webgpu-consumer.wasm` + VLM consumer:
   ```bash
   WASI_SDK=$HOME/.tegmentum/wsvm/<new> \
   LLAMA_LIB_DIR=/tmp/llama_link_dir_wasip2_<new> \
       cargo build --target wasm32-wasip2 --release \
       -p ggml-webgpu-consumer
   ```
   (plus the VLM equivalent).
2. Recompose:
   ```bash
   cargo run -p text-generation-runner --bin compose-via-ggml-webgpu --release
   ```
3. Verify all-@0.2.12 via `wasm-tools component wit`.
4. Add wasmos wac recipe
   `components/compositions/llama-webgpu-browser.wac` +
   cognition `scripts/compose-llama-webgpu-wit-components.sh`.
5. Author `web/src/runtime/llama-webgpu-wit.js` +
   `<cognition-llama-webgpu-wit>` element +
   `llama-webgpu-wit.html`.  The browser host needs to satisfy
   `cognition:ggml-webgpu-consumer/backend@0.1.0` — port the
   routing from the existing adopt-wasm path.
6. Repeat for vlm (shares substrate, different model + mtmd
   image-attention path).

---

## Cluster B — WIT-pilot → main-panel switch (unlocks 3.4)

### Current shape

The 9 shipped WIT pilots exist as parallel pages
(`detect.html`, `segment.html`, `ocr.html`,
`gliner-wit.html`, `embed-minilm-wit.html`, `embed-e5-wit.html`,
`embed-nomic-wit.html`, `classify-wit.html`, `speech-wit.html`),
each wiring the composed native-shape artifact through
`@wasmos/browser-primitives`.  The three detect/segment/ocr
pages are the only ones that fully replaced their adopt-wasm
counterparts; the other six keep the main `.html` page on
adopt-wasm because the WIT pilot traps on `host:onnx-runtime` +
`host:litert-runtime` + OPFS backing until wired.

### Why main-panel switch is NOT just a URL change

Each WIT pilot right now:
- Instantiates the composed artifact.
- Traps on every ORT/LiteRT/image/model-store call.
- Does no inference.

To replace the main `.html`, each capability needs:
1. A real ORT (or LiteRT) router registered through
   `@wasmos/browser-primitives`'s invoker, satisfying the three
   `host:onnx-runtime/runtime@0.1.0` methods.  Code already
   exists in `web/src/runtime/onnx-runtime-impl.js` — just needs
   plumbing through the WIT path's invoker.
2. OPFS backing threaded through `wasmos:browser/opfs` so model
   bytes land at a preopen path the composed artifact can read.
   Code already exists in `web/src/runtime/xet-model-fetch.js`
   (OPFS fetcher) + the `OpfsBackend` surface already supports
   this — the panel's runtime driver just needs to supply the
   backend instead of a trap.
3. Image preprocessing for classify (`wasmos:image/image`) —
   already implemented at
   `web/src/runtime/wasmos-image-browser-impl.js`.  Thread it
   through classify-wit's invoker.
4. Model-store routing for classify (`tegmentum:cognition-model
   -store/types`) — xet-wasm's model-store adopt-wasm consumer
   has routing; port.

Then flip each main `.html` page's element from
`<cognition-{cap}>` to `<cognition-{cap}-wit>` (or rename the
WIT element to the base name).

### Session plan per panel

Standard recipe, estimated 1 session per capability:

**B.1 Thread ORT router through the WIT invoker.**  Pick one of
the six panels still on adopt-wasm (recommend `gliner-wit` —
smallest surface, 1 model, no image path).
  - Add `routeOrt(bytes)` to `web/src/runtime/gliner-wit.js`
    using the existing `onnx-runtime-impl.js`.
  - Replace `makeTrapRouter('host:onnx-runtime (…)')` with the
    real router.
  - Confirm Instantiate → warmup → one real `session.load` call
    succeeds.

**B.2 Thread OPFS backing through browser-primitives.**
  - Add an `OpfsBackend` wrapping `xet-model-fetch.js`'s OPFS
    writer; pass it to `createBrowserPrimitivesRegistrations
    ({ opfs: { backend } })`.
  - Open gliner model via `host:onnx-runtime` with a model-ref
    pointing at the OPFS preopen.
  - Confirm `extract(text, labels)` returns real entities.

**B.3 Repeat for each remaining capability** (embed-minilm,
embed-e5, embed-nomic, speech) — each 1 session.  classify adds
step B.4 below.

**B.4 (classify only) Image preprocessing + model-store wiring.**
  - Thread `wasmos:image/image` router from
    `wasmos-image-browser-impl.js`.
  - Thread `tegmentum:cognition-model-store/types` router from
    xet-wasm's adopt-wasm path.

**B.5 Main-panel flip + delete old element.**  For each
capability where B.1-B.4 land:
  - Rename `<cognition-{cap}-wit>` → `<cognition-{cap}>`
    (delete the old element file).
  - Point the main `.html` page's `<cognition-{cap}>` tag at
    the new element (no page change required if the element
    name is reused).
  - Remove the capability's `*-wit.html` pilot page.

Session cadence:

| Session | Work | Status |
|---|---|---|
| 1 | gliner (ORT router + inference) | ☑ `9f4038fb` |
| 2 | embed-minilm + embed-e5 + embed-nomic (shared factory) | ☑ `d771cc42` |
| 3 | detect/segment/ocr (ORT router — same recipe) | ☐ next |
| 4 | classify (needs browser host:litert-runtime impl) | ☐ blocked |
| 5 | speech (multi-model warmup; port speech.js router stack) | ☐ pending |
| 6 | 3.4 deletions | ☐ gated by 3/4/5 |

### Session 4 (classify) blocker

The classify-litert composed artifact imports
`host:litert-runtime/runtime@0.1.0` as an outer dep.  The
adopt-wasm classify driver (`web/src/runtime/classify-litert.js`)
does NOT satisfy this import — it bundles LiteRT inside its
`.adopt.wasm` composed artifact via the wasi-nn-litert-component
sub-component.

For the WIT path to run inference, the browser host needs to
supply `host:litert-runtime/runtime@0.1.0`.  No such JS impl
exists in `web/src/runtime/` today.  Options:

- (a) **Port the Rust `wasi-nn-litert-component` to a browser
  satisfier.**  Significant work — LiteRT itself is C++ and would
  need a wasm compile with WebGPU backend as the satisfier.
  Memory `[[litert-webgpu-dispatch-batch]]` documents an existing
  LiteRT WebGPU adopt lane; that same runner could be lifted into
  a `host:litert-runtime` JS router following the shape of
  `web/src/runtime/onnx-runtime-impl.js`.
- (b) **Rebuild classify's native-shape artifact without external
  LiteRT.**  Bundle LiteRT inside the composed wasm the way the
  adopt-wasm chain does (via wasi-nn-litert-component as a plug).
  Then `host:litert-runtime` is no longer an outer import.

Decision pending.  (a) matches the arc's spirit (ADR-0004
host-primitive pattern); (b) is faster but duplicates work.

### Session 5 (speech) scope

Speech's adopt-wasm path (`web/src/runtime/speech.js`) is 2800+
LOC with multi-model warmup, voice-bundle handling, espeak-ng
data mounting, and uses `boot.driver.callExport` directly rather
than `invoker.invoke`.  Porting to the WIT path is bounded but
larger than the embed/gliner recipe — needs its own session
plus likely refactor of speech.js to extract reusable pieces
(mirror of ort-router-shared.js + _embed-wit-common.js).

### Phase 3.4 deletions (after all B sessions land)

Explicit list, ordered safest-first:

1. **Delete `.adopt.wasm` artifacts under `web/public/runtime/`**
   for every capability whose main panel now runs through the
   WIT path.
2. **Delete `scripts/compose-*adopt*.sh`** for the migrated
   capabilities.
3. **Delete inline WASI router registrations in
   `web/src/runtime/speech.js`** once speech is on the WIT path.
4. **Delete `web/src/runtime/wasi-fs-impl.js`,
   `wasi-fs-impl-p23.js`, `wasi-io-impl.js`,
   `wasi-http-impl.js`** once `grep -rE "wasi-(fs|io|http)-impl"
   web/src/` returns zero.
5. **Delete `web/src/runtime/wasip2-host-primitives-router.js`**
   (or equivalent) if any; its callers are the adopt-wasm panels.
6. **Delete `wasip2:host/primitives` import satisfiers** anywhere
   they live in cognition's browser code.
7. **Delete `*-wit.html` pilot pages** that got merged back into
   the main `.html` panel.

Expected net: ~2000 LOC of router zoo removed.  Acceptance:
`cd web && npm run build` + `cd web-vela && npm run build` both
pass; every main `.html` panel still boots and runs inference.

### Non-blocked panels in Cluster B

Three capabilities' main panels (detect, segment, ocr) are
already on the WIT path.  Their `.html` pages don't have an
adopt-wasm counterpart to retire, but step 3.4 for THEIR
substrate still applies: the three ORT router stubs they trap
on are the same follow-up as B.1 above.

---

## Cluster C — wasi-native compositions parity (minor)

Shipped a single native wac recipe (`detect-native.wac`).  Nine
more parallel recipes could be scaffolded (segment-native,
ocr-native, gliner-native, embed-minilm-native, embed-e5-native,
embed-nomic-native, classify-native, speech-native, and
llama/vlm when Cluster A clears).  Each is a byte-identical copy
of its browser twin with `browser` → `native`.

Deferred: there is no Node consumer today.  When one surfaces
for a specific capability, scaffold just that one wac.  All ten
could be scripted in ~30 minutes if a consumer wants the full
set up-front.

Session plan:

```bash
cd wasmos/components/compositions
for f in segment ocr gliner embed-minilm embed-e5 embed-nomic classify speech; do
    sed 's/wasmos:browser/wasmos:native/g; s/-browser@/-native@/g' \
        "$f-browser.wac" > "$f-native.wac"
done
```

Then one commit per capability (or one bulk commit for all nine)
to `wasmos/`.

---

## Priority (updated after Sessions 1-3)

1. **Session 3 follow-up — detect/segment/ocr full inference** —
   investigation outcome 2026-10-01: these composed artifacts
   expect model bytes via `wasi:filesystem` preopens (not
   warmupSession).  Wiring the OPFS backend end-to-end hit a
   deeper blocker: the wasi-preview1-component-adapter inside
   each composed artifact walks `wasi:filesystem/preopens.get-
   directories` but `__wasilibc_find_abspath` never matches any
   preopen label (tried `/models`, `/models/yolov8n`, `models`,
   `/`).  Adapter never calls `wasi:filesystem/types.open-at`.
   Root cause unidentified; candidates:
     - wasi-browser-fs's Descriptor resource for preopens isn't
       being recognized as a directory by wasi-libc
     - preview1-adapter-provider-46.0.1 has a wasi:filesystem
       binding mismatch
     - a wasi:filesystem/types method the adapter calls on the
       preopen descriptor errors silently
   Workarounds (choose one per capability):
     (a) Rebuild inference-provider-ort with the
         `wasmos-artifact-service` cargo feature; wire the
         existing `web/src/runtime/artifact-service-impl.js`.
         Sidesteps wasi:filesystem entirely.
     (b) Embed model bytes inline in detect/segment/ocr-component
         (loses xet-caching).
     (c) Fix wasi-browser-fs so `wasi:filesystem/preopens` is
         accepted by wasi-libc's `__wasilibc_find_abspath`.
         Highest value but needs component-model expertise.
   Current state: detect-wit boots, fetches YOLOv8n ONNX via
   Xet, instantiates the composed guest, but detect() calls
   fail at the `std::fs::read("/models/yolov8n/model.onnx")`
   step inside inference-provider-ort.
2. **Cluster A** (ecosystem-blocked) — park on A1 (wait for
   upstream wasi-sdk) unless a dated requirement forces A2 or
   A3.
3. **Session 4 (classify)** — pick (a) or (b) per the blocker
   section above.  (b) is faster; (a) matches arc spirit.
4. **Session 5 (speech)** — bounded multi-model warmup port;
   wait until the detect/segment/ocr invoke pattern is proven on
   one capability so there's a working template.
5. **Cluster C** (minor, deferred) — do when a Node consumer
   surfaces.

## Risks + mitigations

- **Cluster B regressions.**  Each panel switch replaces the
  adopt-wasm element with the WIT element in-place.  If the
  WIT element's inference path has a bug the adopt-wasm element
  didn't, the main panel breaks silently.  Mitigation: keep the
  `*-wit.html` pilot page one commit after the main-panel flip
  so a user can click to the pilot and verify equivalence; only
  delete the pilot in the 3.4 deletion batch.
- **ORT router double-wiring.**  The adopt-wasm path and the WIT
  path both import `host:onnx-runtime` with their own routing.
  During the per-panel migration both are live until the main
  panel flips.  Mitigation: keep each panel's WIT-path ORT
  router separate from the adopt-wasm one until 3.4 removes the
  adopt code; don't try to share.
- **OPFS namespace collisions.**  Each capability has its own
  xet-cache namespace today (cognition-{model-name}).  The WIT
  path's OPFS backend needs the same namespace structure or the
  user's existing cached models become orphans.  Mitigation:
  mirror the adopt-wasm namespace exactly in the WIT path's
  `OpfsBackend` configuration.

## Pointers

- Compose scripts: `cognition/scripts/compose-*-wit-components.sh`
  (nine recipes shipped).
- Panel elements: `cognition/web-vela/src/elements/
  cognition-*-wit.mjs`.
- Runtime drivers: `cognition/web/src/runtime/*-wit.js`.
- Rust components: `wasmos/components/wasi-{browser,native}-*/`.
- WAC recipes: `wasmos/components/compositions/*-browser.wac` +
  `detect-native.wac`.
- JS seams: `wasmos/packages/{browser,native}-primitives/`.
- Node smoke: `wasmos/examples/native-host/smoke.mjs`.
