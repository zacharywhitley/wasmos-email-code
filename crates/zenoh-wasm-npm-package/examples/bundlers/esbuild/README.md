# esbuild example — @tegmentum/zenoh-wasm

A minimal esbuild consumer that opens a session, publishes one sample,
and receives it via local-echo subscribe.

## Run

Start `zenohd` first (see the Vite example's README).

```sh
npm install
npm run build       # emits dist/
npm run serve       # esbuild dev server on :5177

# Then open http://127.0.0.1:5177/?ws=ws://127.0.0.1:7447/
```

## Config knobs that mattered

See `esbuild.config.mjs` for the annotated version. Summary:

1. **`loader: { '.wasm': 'file' }`** — the load-bearing knob. Without
   this, esbuild's default `.wasm` loader is `binary`, which base64-
   inlines the file into the JS bundle. That inflates the bundle by
   ~35% AND breaks the wrapper's `new URL('./session.core.wasm',
   import.meta.url)` pattern (esbuild would rewrite it to a data-URL
   inlined in the JS, not a fetchable sibling).

   The task hint says "`--loader=binary`" — that is the **wrong**
   loader for this wrapper. `file` is what emits a URL-addressable
   asset.

2. **`external: ['node:*']`** — the transpiled `session.js` guards
   `import('node:fs/promises')` behind `if (isNode)`. esbuild would
   otherwise try to bundle Node built-ins for the browser and error
   out. `external: ['node:*']` lets those imports pass through
   untouched; they never run in a browser because the guard is
   false.

3. **`platform: 'browser'` + `format: 'esm'`** — required for
   top-level await and `import.meta.url` semantics.

4. **`target: 'esnext'`** — anything below esnext triggers esbuild's
   TLA polyfill, which conflicts with the wrapper's own TLA graph.

5. **`assetNames: 'assets/[name]-[hash]'`** — mirrors Vite/Webpack
   for portability of the emitted `dist/` shape.

6. **Custom `wasm-copy` plugin** — belt-and-suspenders. esbuild
   recognises the `new URL('./x', import.meta.url)` pattern and
   emits the sibling wasm files automatically today, but the
   pattern-recognition is fragile across esbuild versions. The
   plugin copies the four `session.core*.wasm` files into `dist/
   assets/` unconditionally.

## What esbuild does well

- Fastest build of the three bundlers here: ~30-50 ms cold.
- Config is a single JS file, one call to `esbuild.build({...})`;
  no plugin ecosystem to navigate.
- Emits ESM with no wrapper glue; the output is small and grep-able.

## What esbuild does badly

- Its scope is narrower than Vite/Webpack — no built-in dev server
  with HMR, no HTML rewriting, no CSS handling out of the box.
  This example synthesises HTML rewriting inline; a real consumer
  will probably want a Vite-shaped `astro`/`vite` shell around
  esbuild rather than using esbuild directly.
- The `binary` vs `file` loader footgun (see knob #1) is the
  single most common thing new consumers hit.

## Where the wasm files end up in the build

```
dist/
├── main.js
├── main.js.map
├── index.html
├── session.core.wasm
├── session.core2.wasm
├── session.core3.wasm
└── session.core4.wasm
```

The four `session.core*.wasm` files land in `dist/` (siblings of
`main.js`) because that is where the wrapper's inlined
`new URL('./session.core.wasm', import.meta.url)` resolves at
runtime. Any change to the wrapper's URL construction (e.g. moving
the wasm assets under a subpath) would require this plugin to be
updated. See `esbuild.config.mjs` for the annotated placement.
