# Webpack 5 example — @tegmentum/zenoh-wasm

A Webpack 5 consumer that opens a session, publishes one sample, and
receives it via local-echo subscribe.

## Run

Start `zenohd` first (see the Vite example's README).

```sh
npm install
npm run build       # emits dist/ (static, servable by anything)
npm run serve       # webpack-dev-server on :5176

# Then open http://127.0.0.1:5176/?ws=ws://127.0.0.1:7447/
```

## Config knobs that mattered

See `webpack.config.js` for the annotated version. Summary:

1. **`experiments.asyncWebAssembly: true`** — Webpack 5 supports wasm
   natively only behind this experiment flag. Without it every
   `.wasm` import throws `'javascript/auto' is deprecated for wasm`.
2. **`experiments.topLevelAwait: true`** — the wrapper uses TLA;
   opt-in in Webpack 5.
3. **`type: 'asset/resource'` for `.wasm`** — the wrapper uses
   `new URL('./session.core.wasm', import.meta.url)` and needs the
   file emitted as a URL-addressable asset, NOT parsed as a
   WebAssembly module (which would try to link imports Webpack
   knows nothing about).
4. **`parser.javascript.url: 'relative'`** — keeps `new URL(...)`
   references pointing at emitted assets under `dist/assets/`.
5. **`resolve.symlinks: false`** — the wrapper is installed via
   `file:../../..`, which npm symlinks. Setting `symlinks: false`
   keeps the resolution graph based on the symlink-relative view,
   which is what dep dedup expects.
6. **`ignoreWarnings` for dynamic imports** — the wrapper's
   `await import('../runtime/wasm/session.js')` triggers Webpack's
   "Critical dependency: the request of a dependency is an
   expression" heuristic. The import target IS a fixed string; the
   warning is a false positive.
7. **`performance.maxAssetSize: 8 MiB`** — Webpack's default 244 KiB
   asset budget prints a warning per build; the largest wasm asset
   is 6.6 MiB. Bumped to keep builds quiet.
8. **`NormalModuleReplacementPlugin` for `node:` scheme** — the
   jco-transpiled `session.js` guards a `dynamic import('node:fs/
   promises')` with `if (isNode)`. Vite externalizes `node:*` for
   browser targets automatically; Webpack 5 throws
   `UnhandledSchemeError` unless you route the request to a stub
   (`src/node-scheme-stub.js`). This is the single biggest first-
   time-consumer surprise for Webpack; without the plugin the build
   dies with a stack trace that never mentions "browser target".

## What Webpack does well

- Bundles everything (wasm + JS + shim) into one deterministic
  `dist/` directory that a plain static-file server can serve.
- The wasm assets get content-hashed filenames — cache-busting for
  free.
- One config file surfaces every bundler decision (asset handling,
  loader chain, dev server) — less magic than Vite.

## What Webpack does badly

- The four-flag opt-in dance for wasm + TLA + URL parsing is not
  obvious. First-time consumers typically hit at least two errors
  before landing here.
- Webpack's `ignoreWarnings` is imprecise; wildcarding by module
  regex may silence real warnings later. Keep an eye out.
- Build time is noticeably slower than Vite (Rollup + esbuild). A
  clean `webpack build` here takes ~3-5 s vs Vite's ~250 ms.

## Where the wasm files end up in the build

```
dist/
├── bundle.<hash>.js
├── index.html
└── assets/
    ├── session.core.<hash>.wasm    (~55 KiB)
    ├── session.core2.<hash>.wasm   (~12 KiB)
    ├── session.core3.<hash>.wasm   (~6.6 MiB)
    └── session.core4.<hash>.wasm   (~16 KiB)
```
