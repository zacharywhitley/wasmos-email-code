# @cognition/elements — Vela component library

Browser-native custom elements exposing each Cognition ML
capability as a DOM primitive.  Drop the tag anywhere DOM
lives — plain HTML, a Vela app-shell's rendered subtree, a
React/Vue/Svelte tree.  No framework mediation.

## Quick start

```html
<script type="module" src="/src/elements/index.mjs"></script>

<cognition-decision></cognition-decision>

<script>
  document.querySelector("cognition-decision")
    .addEventListener("cognition-result", (e) => {
      console.log(e.detail.result);  // { summary, distribution }
    });
</script>
```

Every element exposes the same shape:

- **Attributes** — configure at mount time (`<cognition-decision model="…">`).
- **Methods** — `el.ready → Promise`, `el.run(...)` to trigger
  programmatically.
- **Events** — `cognition-ready`, `cognition-run-start`,
  `cognition-result`, `cognition-error`.

Every element owns its own ML pipeline (composed wasm + xet
cache + shim) and renders its own shadow DOM.  Framework
integration is DOM-native.

## Prerequisites

Build the wasmos packages once:

```sh
cd ~/git/wasmos/vela-wasm
pnpm --filter '@wasmos/protocol' --filter '@wasmos/codec' \
     --filter '@wasmos/dom-patcher' --filter '@wasmos/sdk' run build
```

Stage the composed ggml-webgpu shim under
`web/public/runtime/`:

```sh
cd ../cognition
bash crates/cognition-webgpu-c-shim/scripts/spike-d1-full.sh
bash scripts/compose-ggml-webgpu-runtime.sh
```

## Run

```sh
npm install --ignore-scripts
npm run dev
# http://localhost:5273/
```

## Panel status

| Panel | Element | Runtime |
| --- | --- | --- |
| Decision | `<cognition-decision>` | live |
| VLM | `<cognition-vlm>` | live |
| Llama-webgpu | `<cognition-llama-webgpu>` | live |
| Speech | `<cognition-speech>` | live |
| Embed | `<cognition-embed>` | live |
| Embed E5 | `<cognition-embed-e5>` | live |
| GLiNER | `<cognition-gliner>` | live |
| OpenCV | `<cognition-opencv>` | live |
| Pipeline graph | `<cognition-pipeline-graph>` | live |
| Flow editor | `<cognition-flow-editor>` | live |
| Object detection | `<cognition-detect>` | substrate ready; runtime wrapper pending |
| Segmentation | `<cognition-segment>` | substrate ready; runtime wrapper pending |
| OCR | `<cognition-ocr>` | substrate ready; runtime wrapper pending |
| Image classification | `<cognition-classify>` | substrate ready; runtime wrapper pending |

The four pending elements ship a stable tag with a clear
"runtime wrapper needed" placeholder.  Wiring recipe in
`docs/vela-migration.md`.

## Architecture

Custom elements are the primary artifact.  Everything else —
plain HTML pages, the vela app-shell demo (`shell.html`), the
React demo at `../web/` — consumes them the same way.

See `docs/vela-migration.md` for the full architecture and per-capability wiring recipes.
