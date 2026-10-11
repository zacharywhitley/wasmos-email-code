# Milestone 6 — Completion

Scope: `docs/architecture.md` Part I §18 Milestone 6 — "Build a minimal
demonstration application. The application should contain no
Inflect-specific AI logic. Target application logic: get speech service
→ call synthesize() → play result."

No separate plan doc for M6 (the arch doc §18 was short enough and the
work factored cleanly into two parallel agents). This doc summarizes
what shipped, what worked, what's still rough, and what's deferred.

Reads on top of [`milestone-5-completion.md`](milestone-5-completion.md).

---

## 1. Status

Milestone 6 is done. The demo lives under `web/` and produces audio
end-to-end in a JSPI-capable browser (Chrome/Edge 137+). The UI has no
Inflect-specific AI logic — the only "AI glue" JS in the browser is
`web/src/wav.js` (a 63-line PCM→WAV encoder), which is a media-format
concern, not a model concern.

Gates from the arch doc §18 Milestone 6 target logic:

| Gate | State |
| --- | --- |
| **Get speech service** | ✅ `web/src/speech.js` — lazily instantiates the jco-transpiled component, caches the binding across calls. |
| **Call synthesize()** | ✅ `web/src/App.jsx:42` — `await synthesize(text, { speed, variation, seed })`. |
| **Play result** | ✅ `web/src/wav.js` + `URL.createObjectURL` + one-reused `<audio>` element per session. |

And from arch doc Part I §6 (Browser Boundary):

> Browser JavaScript should ideally be limited to:
> 1. acquiring user/browser input;
> 2. invoking semantic operations;
> 3. presenting their results.

`web/src/App.jsx` does all three and nothing else. The AI-shaped work
(text normalization, tokenization, phonemization overrides, encoder,
z_p construction, decoder, edge fade, concat, clamp) lives inside the
Wasm component. The two temporary imports (`internal:inflect/phonemizer`,
`tegmentum:ai/inference`) get host implementations in `web/src/host/`,
which are AI-shaped but *not application code* — they're the browser's
share of the seams and would be replaced wholesale by different
providers (Milestone 9) without touching the app.

**Non-goals held:**

- No WasmOS integration (Milestone 7).
- No JavaScript elimination beyond what falls out naturally (Milestone 8;
  the phonemizer host still uses the `phonemizer` npm package, which is
  the M4.6 elimination target).
- No alternative provider (Milestone 9).
- No progress reporting, no streaming synthesis, no voice selection —
  all deferred per `docs/milestone-3-speech-wit.md` §5.

---

## 2. Execution: two parallel agents

Split by concern to allow parallelism:

- **Agent A** built the browser shell — `web/` Vite scaffold, jco
  transpilation pipeline, React UI, one-`<audio>`-element playback
  reuse, `scripts/copy-models.mjs` asset pipeline, WAV encoder.
  Placeholder host files.
- **Agent B** wrote the two real host modules — `web/src/host/phonemizer.js`
  (via the `phonemizer` npm package + Safari polyfill + clause-punctuation
  reinsertion, matching the reference frontend) and `web/src/host/inference.js`
  (via `onnxruntime-web` with the same entry-point strategy the reference
  frontend documented: `/webgpu` for the native EP, `/wasm` fallback,
  iOS-off, `?force-webgpu=1` override). Session cache by model name,
  serialized loads.

Ran in isolated worktrees. Overlap was exactly the two placeholder files
Agent A wrote in Agent B's territory — resolved at merge by taking
Agent B's real files.

Commit trail on `main`:

- `2079fcc` — `feat(web): browser demo shell + UI (Milestone 6, half A)`
- `4daa0f7` — `feat(web): host imports for phonemizer + inference (Milestone 6, half B)`
- `71ea1de` — `fix(web): wire up the merged browser demo (Milestone 6 stitch)`
- `<this>` — `docs: close out Milestone 6`

---

## 3. The stitch commit — what parallel-agent output didn't cover

The two agents worked against the same WIT but couldn't verify each
other's assumptions. Four merge-time issues surfaced and are fixed in
commit `71ea1de`:

**Sync-vs-async host imports (the biggest one).** jco's default
transpile mode wraps host imports in a synchronous `_withGlobalCurrentTaskMeta`
that returns whatever `fn()` returns. If the host returns a Promise, the
Promise silently becomes the "result" and downstream code treats it as
a shaped value — visible in the transpile source at
`web/src/inflect/inflect_component.js` if you look at how the trampolines
call `fn: () => invoke(...)`. Agent B wrote the three genuinely async
functions (`phonemize`, `load`, `invoke`) as `async` — correct for a
browser, unusable for jco's default sync mode.

Fix: pass `--async-mode jspi --async-imports internal:inflect/phonemizer#phonemize --async-imports tegmentum:ai/inference#load --async-imports tegmentum:ai/inference#invoke` to `jco transpile`. jco then wraps those imports in `_withGlobalCurrentTaskMetaAsync` (with `await fn()`) and marks the corresponding wasm trampolines with `WebAssembly.Suspending`, and wraps the exported `synthesize` with `WebAssembly.promising`. Result: `speech.synthesize()` returns a Promise; the host imports get properly awaited across the wasm boundary. **Consequence: the demo requires a JSPI-capable browser** (Chrome/Edge 137+ have JSPI stable; Firefox and Safari don't yet).

**npm dep hoisting.** Agent B declared `phonemizer` and `onnxruntime-web`
in a nested `web/src/host/package.json` for standalone Node tests. Vite
and Rollup resolve from the top-level `package.json` when bundling; the
build failed until those two deps got promoted. Fixed by moving them to
`web/package.json` and deleting the nested manifest — Agent B's tests
still work via npm's parent-directory hoisting.

**Model resource name mismatch.** The jco transpile does `import { Model, invoke, load } from 'tegmentum:ai/inference'`, but Agent B named the resource class `LoadedModel` (readable, sensible). Fix: `export { LoadedModel as Model }` in `web/src/host/inference.js`.

**Missing `await`.** `App.jsx:42` had `const audio = synthesize(...)` — un-awaited. In JSPI mode `synthesize` returns a Promise; the un-awaited assignment tried to `.samples` a Promise. Fix: `await`.

None of the four is blame-worthy — each is at the boundary between the
two agents' scopes, and the WIT alone doesn't fully determine the
sync/async story. All four should be documented in `web/README.md` for
future contributors; the JSPI requirement is the most visible one.

---

## 4. Runtime browser support

| Browser | JSPI | Demo works? |
| --- | :-: | :-: |
| Chrome 137+ | ✅ | ✅ |
| Edge 137+ | ✅ | ✅ |
| Firefox | ❌ | ❌ |
| Safari | ❌ | ❌ |

JSPI (WebAssembly JavaScript Promise Integration) is what lets the wasm
component call an async JS import (`session.run(...)`, `fetch(...)`,
`phonemize(...)`) and wait for the Promise to resolve. The alternatives
are:

- **Asyncify** — transform the wasm to be re-entrant. jco 1.26 has no
  `--async-mode asyncify` flag; would need external tooling to run
  `wasm-opt --asyncify` on the produced component. Adds runtime overhead
  and code size. Works everywhere but is a much bigger surgery.
- **Restructure the component to be sync-only** — the component exposes
  primitives (tokenize, apply overrides, build z_p, fade, etc.); JS
  orchestrates ORT calls between them. Loses the "component owns the
  pipeline" architecture that the whole project is proving out.
- **Wait for Firefox and Safari to ship JSPI** — reasonable timeframe;
  both engines are working on it.

For a Milestone 6 demo, JSPI + a browser-support note in
`web/README.md` is the right trade. The alternative-provider work in
Milestone 9 might revisit this — TVM-produced components could
plausibly avoid async imports entirely if inference stays sync inside
the artifact.

---

## 5. Warts and follow-ups

**The Node subprocess phonemizer disappears here, replaced by the
`phonemizer` npm package.** Same espeak-ng under the hood (via WASM);
different plumbing. Milestone 4.6 (bundling espeak-ng into the
component) would eliminate both the npm dep and the
`internal:inflect/phonemizer` WIT import in one stroke. Still deferred.

**Model asset ergonomics.** `web/scripts/copy-models.mjs` reaches into
the sibling `inflect-tts` checkout via `INFLECT_TTS_ROOT`. For a real
distributable demo this becomes fetching from a public URL, or a
WasmOS artifact service (Milestone 7). Today's script is dev-only.

**Component artifact size.** 1.5 MB gzipped→720 KB. Adding espeak-ng
(M4.6) would bump this to ~2.5–4 MB. Still under any reasonable
"one-page-app" budget; would be worth splitting into a lazy-loaded
chunk if the demo grew UI beyond the current form.

**Bundle stats** from `npm run build`:

| Chunk | Raw | Gzip |
| --- | ---: | ---: |
| `inflect_component-*.js` | 1,495 KB | 719 KB |
| `index-*.js` (app + React) | 199 KB | 63 KB |
| `ort.webgpu.bundle.min-*.js` | 112 KB | 37 KB |
| `ort.wasm.bundle.min-*.js` | 72 KB | 24 KB |
| `index-*.css` | 2 KB | 1 KB |
| **Total** | **~1.9 MB** | **~845 KB** |

**Two temporary WIT imports still remain** and are documented as
temporary in their doc-comments:

- `internal:inflect/phonemizer` — goes away with Milestone 4.6.
- The `internal:inflect` package with `Cargo.toml`'s
  `[package.metadata.component.target.dependencies]` entry — goes away
  when the phonemizer does.

**Milestone 4 warts that survived:** `cargo test` still needs
`cargo component build` first for bindings; `PKG_CONFIG_PATH=` still
needed for the native `crates/inflect-component-host` build. Both are
in the M4/M5 completion docs; neither is M6's problem.
(**Update:** `LIBONNXRUNTIME_NO_PKG_CONFIG=1` is the cleaner single-var
alternative and is what current tests use — adopted in the M10.6
hygiene round.)

---

## 6. Deferred follow-ups

- **Milestone 4.6** — bundle espeak-ng. Removes the last "AI glue"
  npm dep (`phonemizer`) and simplifies the browser build.
- **Firefox/Safari support** — either wait for JSPI to ship in those
  engines or invest in an asyncified alternative build path.
- **Model variant selection UI** — currently hardcoded to
  `inflect-nano` in `web/src/App.jsx` (via the model name inside the
  component). Adding a dropdown would need to plumb the choice down
  to the component (via a new WIT method) or become a WasmOS
  composition concern (Milestone 7).
- **Progress reporting during load / synthesis** — the current UI has
  a busy state but no progress bar. Adding progress requires either a
  callback shape on `wit/speech.wit` (see
  `docs/milestone-3-speech-wit.md` §5) or streaming synthesis.
- **README dev section for the top-level repo** — still doesn't
  document the `cargo test` / `cargo component build` ordering or
  the `PKG_CONFIG_PATH=` workaround (now spelled
  `LIBONNXRUNTIME_NO_PKG_CONFIG=1` — see M10.6 hygiene round). Now
  applies to both native and browser dev loops; time to write it.

---

## 7. What Milestone 6 actually proved

Two things:

**The `web/src/App.jsx` UI is model-agnostic.** Nothing in the app
knows anything about Inflect, ONNX, tensors, phonemization, or ORT.
Text goes in, a `{ sampleRate, channels, samples }` shape comes out,
audio plays. Swapping Inflect for a different TTS component with the
same `tegmentum:ai/speech` interface would touch zero application code
— exactly the outcome architecture.md Part I §21 argued for.

**The abstraction boundary works both ways.** The Wasm component's
imports (phonemizer + inference) have real JS implementations in a
real browser — `phonemizer` npm for one, `onnxruntime-web` for the
other. The seams don't just work "in theory" or "in a Rust CLI"; they
carry real host behavior in a browser page. When Milestone 9 replaces
the ONNX-Runtime-Web-backed provider with a TVM-backed one, the swap
happens in `web/src/host/inference.js` and nowhere else.

The one JSPI caveat is real but architecturally clean: it's a wasm-JS
boundary detail, not a component-architecture problem. When Firefox
and Safari ship JSPI, the demo becomes universally usable with zero
code changes.
