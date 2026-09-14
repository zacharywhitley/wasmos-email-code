# `@wasmos/example-code-render-demo`

Worked example for [`@vela/code-render`](../../packages/code-render/) —
the syntax-highlighting + git-diff-rendering utility that unblocks
the Phase-3 GitHub-viewer rewrite per [`docs/vela-strategy.md §3 Example 4`](../../docs/vela-strategy.md#example-4-github-repository-viewer--later-phase-3).

## What runs

- **Vite dev server on `:5316`.** No backend, no wasm, no fixture
  loader. The two source strings are hardcoded in `src/main.mjs`.
- **Two panels**, both painted client-side from the same fetched
  Shiki grammars + themes:
  - **Left panel** — `highlight(after, {language: "typescript",
    theme: "github-dark"})` producing a Shiki-tokenised HTML block.
  - **Right panel** — `diff(before, after, {language: "typescript",
    theme: "github-dark", wordDiff: true})` producing a unified diff
    with per-line syntax highlighting AND intra-line word-diff
    span-wrapping for paired removed/added runs.

## The fixture

A tiny `greet(name)` function that swaps string concatenation for a
template literal and grows an `exclaim` parameter. Small enough to
inspect at a glance; large enough to prove the diff hunk boundaries,
context lines, word-level highlighting, and syntax-token colouring
all compose in one render pass.

## Run it

```sh
# From the repo root — build the peer package first.
pnpm install
pnpm -F @vela/code-render build

# Then boot the demo.
pnpm -F @wasmos/example-code-render-demo dev
# → http://localhost:5316/
```

`pnpm start` and `pnpm dev` are aliases. `pnpm build` produces a
production bundle in `dist/`.

## What a developer sees

Open `http://localhost:5316/`. Both panels render within a couple of
hundred milliseconds after Shiki loads the TypeScript grammar +
github-dark theme.

- The **left panel** shows the "after" version of the function with
  full syntax colouring — keywords, identifiers, string interpolation
  boundaries, etc. get their own colours from the theme.
- The **right panel** shows one hunk with a context line above and
  below the change, three `+` lines with a green tinted background,
  three `-` lines with a red tinted background, and the changed
  operator / delimiter / interpolation glyphs highlighted inline via
  the `.diff-word-add` / `.diff-word-del` class hooks. The syntax
  colours flow through the diff render because `options.language`
  runs each line through the same Shiki path used for the left panel.

Below the panels a status line reports the number of hunks, added
lines, and removed lines the render produced — useful sanity check
if you tweak the fixture.

## Why this is the entire demo

The whole point of `@vela/code-render` is the pure `(text, options)
-> HTML` shape. The demo demonstrates:

1. Both functions work in a real browser (not just under vitest +
   happy-dom).
2. Syntax highlighting composes with diff rendering via a single
   opt-in option.
3. Word-diff opts in with one flag.
4. The class hooks the CSS styles (`.diff-add`, `.diff-del`,
   `.diff-context`, `.diff-word-add`, `.diff-word-del`,
   `.diff-hunk-header`) do all the theming work — the renderer never
   inlines a background colour. Swapping the CSS custom properties
   in `index.html`'s `:root` block is a full theme swap.

## Bundle size

Two panels + fine-grained lazy Shiki. Measured with `pnpm build`
under Vite 6.4 as of 2026-08-09:

| chunk                                       |     raw |    gzip |
|:--------------------------------------------|--------:|--------:|
| `index-*.js` (shell — Shiki core + jsdiff + demo)| 157.3 KB | **50.8 KB** |
| `typescript-*.js` (grammar — lazy, first `highlight()`)| 209.0 KB | 17.2 KB |
| `github-dark-*.js` (theme — lazy, first `highlight()`)|  11.4 KB |  2.6 KB |
| `wasm-*.js` (Oniguruma WASM — lazy, first `highlight()`)| 622.3 KB | 231.2 KB |
| **first-paint total (shell only)**          |         | **~50.8 KB** |
| **total after first `highlight()`**         |         | **~301.8 KB** |

Every other Shiki grammar + theme is also emitted as an
individual lazy chunk under `dist/assets/`; none of them download
at runtime unless a caller passes their language / theme id to
`highlight()`.

The demo pre-warms the cache with `preloadLanguages(['typescript'])`
+ `preloadThemes(['github-dark'])` at boot, so the two panels
paint on the first frame after the grammar downloads. Without
those preloads, first-paint waits on the dynamic imports (a
few tens of ms on a warm cache, several hundred on a cold cache).

## Where this fits

Lowest tier of the Vela stack — a JS utility package. A higher-level
component (a `<vela-file-view>` custom element, a `<vela-diff-view>`
custom element, or the Phase-3 GitHub-viewer landing when it starts)
would wrap these functions with its own layout, capability wiring,
and reactivity. This demo shows the raw functions producing HTML
that can be consumed either from a plain `.innerHTML` write (as
here) or from a component's `render()` method.
