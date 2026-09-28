# Vite example — @tegmentum/zenoh-wasm

A minimal Vite consumer that opens a session, publishes one sample, and
receives it via local-echo subscribe.

## Run

Start `zenohd` first:

```sh
cargo run --release --package zenohd -- \
    --no-multicast-scouting -l ws/127.0.0.1:7447
```

Then in this directory:

```sh
npm install                              # installs vite + the wrapper via file:
npm run dev                              # dev server on :5173

# or production build:
npm run build
npm run preview                          # serves dist/ on :5175
```

Open one of:

- <http://127.0.0.1:5173/?ws=ws://127.0.0.1:7447/> (dev)
- <http://127.0.0.1:5175/?ws=ws://127.0.0.1:7447/> (preview)

You should see `session opened … received sample: … session closed
cleanly` in the on-page `<pre>`.

## Config knobs that mattered

See `vite.config.ts` for the annotated version. Summary:

1. **`optimizeDeps.exclude`** — Vite's esbuild-based dep pre-bundler
   rewrites `new URL('./x.wasm', import.meta.url)` into a stub if it
   grabs the wrapper. Excluding it forces Vite to serve the runtime
   files as-is.
2. **`assetsInclude: ['**/*.wasm']`** — explicit intent; helps
   Rollup's asset pipeline for production builds.
3. **`build.target: 'esnext'`** — the wrapper uses top-level await
   AND `WebAssembly.Suspending`. `esnext` avoids surprise TLA
   lowering and matches the JSPI browser floor.
4. **`server.fs.allow`** — the `file:` dep symlinks the package
   outside the project's default fs-allow root; widen it so Vite
   will serve the runtime `.wasm` siblings.

## What Vite does well

- Dev server hot-reloads `src/main.ts` edits in <100 ms; the wasm
  files are cached at the browser layer so they don't re-fetch.
- Production build (`vite build`) emits four hashed `.wasm` files
  into `dist/assets/` and rewrites the wrapper's `new URL(...)`
  calls to point at them — no runtime path fixup needed.
- Total prod bundle after `vite build`: see the report emitted by
  the build; the largest single asset is `session.core3.wasm` at
  ~6.6 MiB unstripped, ~2 MiB stripped.

## What Vite does badly

- The `file:` dep + fs-allow interaction is fiddly. A first-time
  consumer whose package is registry-installed won't see it, but
  local-workspace development trips over it.
- Dev-mode dep pre-bundling silently discards the wasm sibling URLs
  unless excluded — the failure mode is a 404 for `session.core.wasm`
  ~200 ms after the page loads, no other diagnostic. Documented above.

## Where the wasm files end up in the build

```
dist/
├── assets/
│   ├── index-<hash>.js
│   ├── session-<hash>.js          (jco glue, ~230 KiB)
│   ├── session.core-<hash>.wasm   (ws-browser guest, ~55 KiB)
│   ├── session.core2-<hash>.wasm  (WASI adapter, ~12 KiB)
│   ├── session.core3-<hash>.wasm  (session guest, ~6.6 MiB)
│   └── session.core4-<hash>.wasm  (WASI adapter, ~16 KiB)
└── index.html
```

Bundle size totals are recorded in `docs/milestone-18-bundlers.md`.
