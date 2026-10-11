# Cognition — Vela integration

## What this is

A browser-native custom-element library that exposes each
Cognition ML capability as one DOM primitive:

```html
<script type="module" src="/src/elements/index.mjs"></script>
<cognition-decision></cognition-decision>
```

Every element:

- Owns its wasm pipeline (composed wasm + xet cache + shim).
- Renders its own shadow-DOM controls + result area.
- Fires `cognition-ready`, `cognition-run-start`,
  `cognition-result`, `cognition-error` CustomEvents.
- Exposes `el.ready → Promise` and `el.run(...)` for
  programmatic use.

## Why this shape

Custom elements are DOM.  Vela's `DomPatcher` renders DOM.
Therefore the widgets work identically:

1. **In plain HTML** — the tag boots on `connectedCallback`.
2. **In a Vela app-shell** — the wasm guest emits a patch that
   inserts the tag; DomPatcher writes it; the browser fires
   `connectedCallback`.  Vela never touches the element's
   internals.  See `shell.html` for a working proof.
3. **In React / Vue / Svelte** — the tag is DOM; drop it in.

No framework mediates.  The element IS the API.

## Layering

```
Vela app-shell (Rust wasm component)
    │  Owns: routing, prefs, "which panel is visible"
    │  Emits: PatchSet placing <cognition-*> tags
    ▼
@wasmos/dom-patcher  ── applies patches to DOM
    ▼
<cognition-decision>, <cognition-embed>, …
    │  Owns: its own ML pipeline + subtree
    ▼
Cognition ML wasm components (unchanged)
```

The state each layer owns is orthogonal:

- App-shell: application state (route, user prefs).  Cross-tab,
  resumable via wasmos-continuity.
- Widgets: per-capability wasm state (KV cache, tokenizer, ORT
  session).  Ephemeral, one-per-view.
- DOM: no application state.  Just a projection.

## Registered elements

**Live** (working runtime + widget):

| Tag | Capability |
| --- | --- |
| `<cognition-decision>` | llama.cpp WebGPU candidate-logits |
| `<cognition-llama-webgpu>` | streaming text generation |
| `<cognition-vlm>` | image + prompt → text |
| `<cognition-speech>` | text → WAV (Inflect TTS) |
| `<cognition-embed>` | nomic-embed sentence vectors |
| `<cognition-embed-e5>` | e5-small-v2 sentence vectors |
| `<cognition-gliner>` | zero-shot NER |
| `<cognition-opencv>` | image ops |
| `<cognition-pipeline-graph>` | wac composition viewer |
| `<cognition-flow-editor>` | editable node canvas |

**Substrate ready, browser runtime wrapper pending** (composed
wasm exists in `cognition/dist/`; needs a
`web/src/runtime/<capability>.js` boot + adopt lane before the
element goes live):

| Tag | Capability | Artifact |
| --- | --- | --- |
| `<cognition-detect>` | Object detection (YOLO / RT-DETR) | `dist/detect.composed.wasm` |
| `<cognition-segment>` | Segmentation (SAM-2, semantic) | `dist/segment.composed.wasm` |
| `<cognition-ocr>` | OCR (CRAFT + TrOCR) | `dist/ocr-pipeline-ort.wasm` |
| `<cognition-classify>` | Image classification (ViT / MobileNet) | `dist/image-classification.vit.composed.wasm` |

## Wiring a new capability

Every element follows the same shape.  To go from
"composed wasm exists" to a live widget:

1. **Author `web/src/runtime/<capability>.js`** — a browser-side
   wrapper that boots the composed wasm through
   `@tegmentum/wasmos-browser` and exposes a `getFooService()`
   returning JS-callable methods.  Cognition already ships this
   pattern for embed / gliner / opencv / speech; the same
   template applies.
2. **(Optional) Author `web/src/adopt/<capability>.js`** — a
   thicker adopt lane if the capability needs WebGPU or bulk
   model bytes.  See `web/src/adopt/llama-webgpu.js` for the
   reference.
3. **Author `web-vela/src/elements/cognition-<capability>.mjs`**
   — copy any of the existing elements as a template.  Replace:
   - Model constants (`hfRepo`, `artifacts`, `namespace`).
   - `_boot()` — model fetch + service warmup.
   - `_runOnce()` — the actual ML call + result render.
4. **Register in `src/elements/index.mjs`.**
5. **Add a page** — either rerun `scripts/gen-panel-pages.mjs`
   (adds a stock shell), or drop the tag anywhere.

That's it.  No Rust changes on the ML side.

## Vela app-shell (optional)

`shell.html` demonstrates the integration with a JS-authored
`ViewSnapshot` fed to `DomPatcher.mount`.  A real Rust wasm
app-shell would emit the same snapshot shape from
`subscribePatches` — the widget integration is identical.

Concretely, a shell wasm component would:

- Own `active_page: enum`, `theme: str`, etc.
- On `mount`, emit a snapshot placing the appropriate
  `<cognition-*>` tags in a layout.
- On commands (route changes), emit
  `replace-node` / `append-child` patches to swap widgets.
- Listen for `cognition-result` events on the mount root and
  forward relevant ones to `session.command` for persistence.

For the demo we skip authoring that Rust component — the
static-snapshot mount in `shell.html` proves the pattern in
15 lines.

## Why the previous approach was wrong

The initial vela port authored a JS-side state store
(`vela-lite`) that drove `DomPatcher` with hand-crafted patches.
This kept bumping into invariants DomPatcher assumes about the
patches its wasm-guest emitters send:

- mount root immutable
- unique ids per subtree
- specific field names (`old` not `node`)
- version-gap validation

Every one of those showed up as a bug because JS wasn't
supposed to author patches at all.  The correct abstraction is
"widgets talk to DOM, DomPatcher paints DOM, they share
nothing" — which is what this library does.
