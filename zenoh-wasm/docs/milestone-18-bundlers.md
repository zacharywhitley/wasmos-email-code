---
milestone: M18-bundlers
date: 2026-07-31
topic: host
status: shipped
patches:
scripts:
  - scripts/m18-bundlers-e2e.sh
  - scripts/m18-browser-driver.mjs
  - scripts/m18-static-server.mjs
examples:
  - crates/zenoh-wasm-npm-package/examples/bundlers/vite
  - crates/zenoh-wasm-npm-package/examples/bundlers/webpack
  - crates/zenoh-wasm-npm-package/examples/bundlers/esbuild
  - crates/zenoh-wasm-npm-package/examples/importmap-hello.html
  - crates/zenoh-wasm-npm-package/pkg/importmap.snippet.html
prerequisite_milestones:
  - M7-npm-package
followup_milestones:
  - M18-deno-distributed
summary: |
  Bundler worked examples — three sibling demos (Vite, Webpack, esbuild)
  consuming `@tegmentum/zenoh-wasm` via a `file:` dep plus a copy-paste
  importmap snippet for bundler-free consumers. Each example builds cleanly
  and passes a Firefox-headless session.open + put + subscribe round-trip
  driven by `scripts/m18-bundlers-e2e.sh`.
---
# Milestone 18 — bundler examples (Vite / Webpack / esbuild) + importmap snippet

Resolves two friction items carried since M9 and M16-a:

- **M9 §"Bundler notes"** — "the wrapper's README documents hints for
  each [bundler] but none are exercised."
- **M16-a friction #9** — `pkg/importmap.snippet.html` in the wrapper
  package for consumers who don't want a bundler.

The goal was NOT a general bundler reference; it was three sibling
worked examples (one per popular bundler) that each build cleanly and
run session.open + put + subscribe under Firefox headless, plus one
copy-paste importmap snippet.

## What shipped

Three sibling directories, all under
`crates/zenoh-wasm-npm-package/examples/bundlers/`:

| Bundler | Entry point            | Config file          |
|---------|------------------------|----------------------|
| Vite    | `vite/src/main.ts`     | `vite.config.ts`     |
| Webpack | `webpack/src/main.ts`  | `webpack.config.js`  |
| esbuild | `esbuild/src/main.ts`  | `esbuild.config.mjs` |

Each example:

- Depends on `@tegmentum/zenoh-wasm` via `file:../../..` so it
  consumes the wrapper as a real npm package (symlinked by npm) with
  no source-level reach-through.
- Installs cleanly with `npm install`.
- Builds cleanly with `npm run build`.
- Passes an end-to-end Firefox-headless round-trip (session.open +
  put + subscribe + local-echo assertion) driven by
  `scripts/m18-bundlers-e2e.sh`.

Plus:

- `crates/zenoh-wasm-npm-package/pkg/importmap.snippet.html` — the
  copy-paste importmap requested by M16-a friction #9. Includes both
  a jsdelivr CDN shape (usable once the package publishes to
  npmjs.com) and a locally-installed shape (works today with the
  file: dep the demo consumer app uses).
- `crates/zenoh-wasm-npm-package/examples/importmap-hello.html` —
  live regression test for the local shape of the importmap snippet.
- `scripts/m18-bundlers-e2e.sh` — turnkey reproducer that boots
  zenohd, iterates the three bundlers, and additionally verifies the
  importmap page. Companion helpers:
  `scripts/m18-static-server.mjs` and
  `scripts/m18-browser-driver.mjs`.

## Verification transcript

Run against a clean checkout with patches 0001-0023, 0025 applied
and zenohd v1.9.0-modified built at release:

```
[m18-e2e] step 1: preflight
  ok: node v26.5.0
  ok: geckodriver (/opt/homebrew/bin/geckodriver)
[m18-e2e] step 2: wrapper dist/ present
[m18-e2e] step 3: start zenohd (ws/127.0.0.1:7460)
[m18-e2e]   zenohd ready
[m18-e2e] step 4: start geckodriver on :4459
[m18-e2e]   geckodriver ready

===== vite =====
[vite] build
  size:   wasm=2122513 bytes  js=159299 bytes  total=2281812 bytes
  browser: http://127.0.0.1:.../index.html?ws=ws://127.0.0.1:7460/
  browser OK — session opened + put + sub round-trip

===== webpack =====
[webpack] build
  size:   wasm=2122513 bytes  js=166271 bytes  total=2288784 bytes
  browser OK — session opened + put + sub round-trip

===== esbuild =====
[esbuild] build
  size:   wasm=2122513 bytes  js=157884 bytes  total=2280397 bytes
  browser OK — session opened + put + sub round-trip

===== importmap (no bundler) =====
  importmap OK — no bundler needed

===== summary =====
  PASS  vite: build + browser
  PASS  webpack: build + browser
  PASS  esbuild: build + browser
  PASS  importmap: bundler-less

m18-bundlers-e2e OK: 4 steps passed
```

## Bundle sizes

Per-bundler `dist/` totals after production build (uncompressed vs.
`gzip -9`). All three bundlers pull in the same four
`session.core*.wasm` files verbatim — the wasm portion is identical
because bundlers do not tree-shake WebAssembly. Only the JS bundle
composition differs.

| Bundler | wasm (uncompressed) | js  (uncompressed) | total   | gzipped |
|---------|--------------------:|-------------------:|--------:|--------:|
| Vite    |            2,122,513 |            159,299 | 2.18 MiB| 838 KiB |
| Webpack |            2,122,513 |            166,271 | 2.18 MiB| 840 KiB |
| esbuild |            2,122,513 |            157,884 | 2.18 MiB| 838 KiB |

Deltas across bundlers: <10 KiB uncompressed, <3 KiB gzipped. The
JS-side variation is entirely bundler runtime overhead (Webpack's
`__webpack_require__` machinery + a small chunk manifest vs.
Rollup's/esbuild's flatter ESM output).

The `session.core3.wasm` guest is ~2 MiB / 786 KiB gzipped and
dominates every bundle. It is the same file every M8-and-later
milestone has measured (documented as `dist runtime` in the wrapper
README's Bundle-size table). No bundler tree-shakes it; no bundler
today has a "which Zenoh capabilities does the consumer actually use"
hook to shrink it further. That is a wrapper-side / upstream-Zenoh
problem, not a bundler one.

## Per-bundler config knobs learned

Config files carry the annotated versions. Table summary:

### Vite

| Knob                        | Purpose                                             |
|-----------------------------|-----------------------------------------------------|
| `optimizeDeps.exclude`      | Skip dep pre-bundling so `new URL(...)` survives    |
| `assetsInclude`             | Explicit `.wasm` asset marker                       |
| `build.target: 'esnext'`    | Preserve TLA; match JSPI floor                      |
| `server.fs.allow`           | Serve `file:`-symlinked wrapper outside project root|

### Webpack 5

| Knob                                       | Purpose                              |
|--------------------------------------------|--------------------------------------|
| `experiments.asyncWebAssembly`             | Opt into wasm-as-module              |
| `experiments.topLevelAwait`                | Opt into TLA                         |
| `module.rules[test: /\.wasm$/, type: 'asset/resource']` | Emit wasm as file, not module |
| `module.parser.javascript.url: 'relative'` | Keep `new URL(...)` targeting emitted assets |
| `resolve.symlinks: false`                  | Deduplicate deps through file: symlink |
| `NormalModuleReplacementPlugin(/^node:/)`  | Stub Node-only `node:fs/promises` imports |
| `performance.maxAssetSize`                 | Silence 244 KiB budget warning       |

### esbuild

| Knob                                    | Purpose                                    |
|-----------------------------------------|--------------------------------------------|
| `loader: { '.wasm': 'file' }`           | URL-of-asset, NOT the `binary` default     |
| `external: ['node:*']`                  | Skip Node-only imports                     |
| `platform: 'browser'` + `format: 'esm'` | TLA + `import.meta.url` semantics          |
| `target: 'esnext'`                      | No TLA polyfill                            |
| Custom `wasm-copy` plugin               | Guarantee siblings land where `import.meta.url` resolves |

The `--loader=binary` hint the M9 doc used is the WRONG loader — it
base64-inlines the wasm into the JS bundle. `file` is the right one.

## The single biggest friction per bundler

Ranked by "how many minutes I lost the first time":

1. **Webpack — `node:fs/promises` UnhandledSchemeError** (~15 min).
   The wrapper's transpiled `session.js` guards `import('node:fs/
   promises')` with `if (isNode)`. Vite externalizes `node:*`
   automatically. Webpack 5 does NOT; the build dies with a stack
   trace that never mentions "browser target". Fix:
   `NormalModuleReplacementPlugin(/^node:/, stub)`.

2. **esbuild — the `binary` vs. `file` loader choice** (~10 min).
   Default is `binary` (base64 inline). Wrapper needs `file` (URL-
   of-asset). Documented in the M9 friction as "`--loader=binary`" —
   that hint was misleading.

3. **Vite — file: symlink + fs.allow** (~10 min). `file:../../..`
   symlinks the wrapper OUTSIDE Vite's default fs-allow root; dev
   server 403s on wasm requests. Fix:
   `server.fs.allow: ['../../../../..']`. Registry-installed
   consumers won't hit this — node_modules would sit inside the
   project root.

## importmap snippet — does it work without a bundler?

Yes. `crates/zenoh-wasm-npm-package/examples/importmap-hello.html`
is the live test — served by a plain static server (the m18
orchestrator's node HTTP server; any http-server / python -m http.
server / Caddy would do) from the package root, no bundler and no
build step. It opens a session, puts, subscribes, and observes the
local-echo delivery. Passes in Firefox 141+ headless.

The snippet at `pkg/importmap.snippet.html` ships in two shapes:

- **Shape A (CDN, jsdelivr)** — jsdelivr URLs assume the package
  is on npmjs.com. `@tegmentum/zenoh-wasm@0.1.0-alpha.2` is on
  GitHub Packages today; the URLs will 404 until that changes. Also
  ships fallback pointers to unpkg and esm.sh.
- **Shape B (locally installed)** — works today via a plain
  `<script type="importmap">` pointing at
  `/dist/index.js` and five `/node_modules/@bytecodealliance/
  preview2-shim/lib/browser/<subpath>.js` entries. The exact shape
  M9 friction #7 asked for.

The five `preview2-shim` subpath entries in the importmap are load-
bearing — importmaps do not resolve subpaths through a bare
specifier root, so each `import '.../cli'`, `.../clocks`,
`.../filesystem`, `.../io`, `.../random` needs its own line. Adding
a new WASI shim to the wrapper would require every consumer to
extend their importmap; that friction persists (see "future work"
below).

## Which bundler to use

**Fresh consumer, no existing bundler in place:** use Vite. Fastest
build (~250 ms), smallest config, best dev-server experience.

**Existing Webpack shop:** the Webpack config file here is a drop-in
starting point. Four experiment flags + one plugin gets it working;
no forks or patches needed.

**esbuild direct consumer:** works, but esbuild's scope is narrower
than Vite/Webpack (no HTML rewriting, no dev-server HMR). A real app
using esbuild will probably want a Vite-shaped shell around it. Use
esbuild directly for CI build steps or library-only builds.

**Bundler-less consumer (raw `<script type="module">`):** copy
`pkg/importmap.snippet.html` Shape B; works with any static HTTP
server. This is the shape the demo consumer app in
`crates/zenoh-wasm-demo-consumer-app/` has used since M9.

## Gotchas real consumers will hit

Ranked by likelihood a first-time consumer hits them in their
first hour:

1. **`file:` deps don't hoist transitive deps.** M9 friction #6
   documented; still true in 2026 npm. If a consumer's project uses
   `file:` to link this wrapper in for local dev, their bundler's
   dep resolution may not find `@bytecodealliance/preview2-shim` at
   the top level. The three bundler examples here work around this
   via bundler-specific config (`symlinks: false` for Webpack,
   `optimizeDeps.exclude` for Vite). Registry-installed consumers
   won't hit this.

2. **Every bundler needs SOMETHING to handle Node-only
   `import('node:fs/promises')`.** Vite externalizes it silently;
   Webpack throws; esbuild errors out without `external: ['node:*']`.
   The wrapper's session.js could grow a `try/catch` guard around
   the dynamic import to make this a one-time build-time non-issue
   — worth a follow-up patch.

3. **Wasm size.** 2 MiB uncompressed / 800 KiB gzipped is a hard
   floor across all three bundlers today because bundlers don't
   tree-shake wasm. Consumers expecting sub-100-KiB assets will be
   surprised. The wrapper README already documents this in its
   Bundle-size table; the bundler examples don't hide it.

4. **JSPI floor.** Chrome 137+ / Firefox 141+ (with pref) / Node
   22.4+. Safari and current Bun will fail at `Session.open()`.
   The examples handle this by logging a warning if
   `WebAssembly.Suspending` is not a function; a real app should
   surface a page-level "unsupported browser" fallback.

5. **Content-Type: application/wasm.** All three bundlers' emitted
   assets rely on the HTTP server sending
   `Content-Type: application/wasm` for `.wasm` files. Most modern
   dev servers do; Apache/Nginx running default configs may not.
   `WebAssembly.compileStreaming` requires the correct MIME. If
   you see `WebAssembly.compileStreaming(): Response has
   unsupported MIME type 'application/octet-stream'`, add the MIME
   mapping to your production server.

## Retro

**What worked without issue**:

- Vite: `optimizeDeps.exclude` + `assetsInclude` + `server.fs.allow`
  and it just built. The wrapper's `new URL(...)` pattern maps 1:1
  to Rollup's asset-emit and Vite's dev-mode asset resolver.
- Webpack: once the four experiment flags and the NormalModule-
  ReplacementPlugin were in place, the build succeeded and the
  browser round-trip worked first try.
- esbuild: fast (~30 ms build). The `file` loader handles the
  common case, and the wasm-copy plugin covers the edge cases.

**What surprised**:

- Webpack's `node:` scheme handling. Every other bundler I've used
  in the last five years transparently drops Node-only imports for
  browser targets; Webpack 5 makes it explicit.
- esbuild does NOT recognise the wrapper's `new URL('./x.wasm',
  import.meta.url)` pattern automatically — the `file` loader
  handles direct imports (`import wasmUrl from './x.wasm'`) but
  not the transitive URL construction inside a dependency's
  transpiled output. The wasm-copy plugin was necessary, not
  optional.
- All three bundlers produced identically-sized wasm output
  (2,122,513 bytes exactly). WebAssembly is genuinely a "copy the
  bytes" story today; there is no bundler-side optimization
  runway left.

**What went sideways**:

- ~10 minutes on esbuild's HTML rewriting logic. My first `<!--
  BUNDLE-->` marker collided with the same string used inside a
  human-readable comment; the `.replace(...)` call grabbed the
  first match. Fixed by switching to a more distinctive
  `<!-- @@BUNDLE@@ -->` marker.
- ~10 minutes on Webpack's `UnhandledSchemeError` before locating
  the right plugin. The error message is verbose but
  never mentions "you're building for the browser and this is a
  Node-only import". Documentation says
  `Webpack supports "data:" and "file:" URIs by default` — true
  but unhelpful.

**Follow-ups**:

- Patch the wrapper's transpiled session.js (or upstream jco) to
  wrap the `import('node:fs/promises')` call in a
  `if (typeof process !== 'undefined')` outer AND a try/catch —
  today it's only guarded by `isNode`, which is checked at call
  time but not at bundle time. This would let esbuild and Webpack
  both drop the import without config.
- A `pkg/importmap.gen.mjs` generator that emits Shape B against a
  consumer's own `node_modules/` layout — because the five subpath
  entries WILL grow as the wrapper adds new WASI shims, and
  hand-editing the importmap is friction #7 of M9.
- A Deno-side bundler example is out of scope here; tracked in the
  M18-deno milestone (see `docs/milestone-18-deno-*.md`).

**Lessons**:

- The bundler story is much better in 2026 than the M9 doc's
  "hints untested" state suggested. All three major bundlers work
  with under 20 lines of config each. The friction is finding the
  RIGHT 20 lines — hence the annotated config files in this
  milestone.
- The M9-era prediction "the wasm asset needs a copy plugin" was
  overcautious. Vite and Webpack both handle
  `new URL(..., import.meta.url)` natively. Only esbuild needs
  the copy plugin, and only because it inlines the wrapper's
  session.js source rather than importing it as a URL-referencing
  module.
- The importmap-based no-bundler path IS a real deployment shape,
  not just a hello-world convenience. The M9 demo consumer app
  ships production-shaped code without a bundler; documenting the
  copy-paste importmap makes that path first-class.
