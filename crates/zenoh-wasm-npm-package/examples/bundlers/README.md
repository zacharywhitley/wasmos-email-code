# Bundler examples

Three sibling worked examples verifying that
`@tegmentum/zenoh-wasm` builds and runs cleanly under the popular
JS bundlers:

| Directory   | Bundler | Notes                                             |
|-------------|---------|---------------------------------------------------|
| `vite/`     | Vite 5  | Fastest build; easiest first-time consumer flow.  |
| `webpack/`  | Webpack 5 | Widest compatibility; more knobs to turn.       |
| `esbuild/`  | esbuild ≥ 0.24 | Fastest cold build; narrowest scope.        |

Each directory is independently runnable:

```sh
cd vite   # or webpack, or esbuild
npm install
npm run build       # emits dist/
```

For an end-to-end round-trip (spins up zenohd, drives Firefox
headless against each dist/), run
[`scripts/m18-bundlers-e2e.sh`](../../../../scripts/m18-bundlers-e2e.sh)
from the repo root.

Bundler-less consumers (raw `<script type="module">` + importmap)
should copy [`pkg/importmap.snippet.html`](../../pkg/importmap.snippet.html);
see [`examples/importmap-hello.html`](../importmap-hello.html) for a
runnable version.

Full retro of config knobs and per-bundler friction:
[`docs/milestone-18-bundlers.md`](../../../../docs/milestone-18-bundlers.md).
