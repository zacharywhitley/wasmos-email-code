# @vela/rich-text demo

Worked example for [`@vela/rich-text`](../../packages/rich-text/).
Full-page block editor + a live sidebar showing the reactive
`stateCell()` JSON.

## Run

```bash
pnpm install
pnpm -F @wasmos/protocol build
pnpm -F @wasmos/rich-text-doc build
pnpm -F @wasmos/blob-store build
pnpm -F @vela/reactive build
pnpm -F @vela/code-render build
pnpm -F @vela/rich-text build
pnpm -F @wasmos/example-vela-rich-text-demo dev
```

Open <http://localhost:5318/>.

## What it shows

Mirrors [`docs/vela-rich-text-editor.md`](../../docs/vela-rich-text-editor.md)
§Phase A "What a developer sees":

1. **Create an in-memory document store** (`createInMemoryDocumentStore()`)
   plus an in-memory blob store (`createInMemoryBlobStore()`); seed
   one PNG blob so the image block has a real handle to hydrate.
2. **Create a document** on the store.
3. **Create a Vela editor** mounted at the page's contenteditable
   root, wired to the blob-store's `get()` (for images) and
   `@vela/code-render`'s `highlight()` (for code blocks).
4. **Prime the editor** with a Markdown seed that exercises every
   lossless block type (heading / paragraph / list / quote / code
   fence). Then JS-side insert an image + a horizontal-rule + a
   callout to exercise the DecoratorNode / ElementNode custom
   blocks that Markdown can't express.
5. **Bind the editor to the document** via
   `bindToDocument(editor, doc, { debounceMs: 500 })`. Every edit
   is coalesced into a single `applyPatch` call after the debounce
   window; the version indicator ticks on each accepted write.
6. **Subscribe the sidebar** to `editor.stateCell()` - it re-renders
   the JSON on every editor update.
7. **Two buttons**: "Save" forces `handle.flush()` (bypasses the
   debounce); "Reload" pulls the current state back from the store
   and merges it into the editor.

## Keyboard shortcuts

The default `@lexical/markdown` shortcut set is wired:

| Shortcut | Effect |
|---|---|
| `Ctrl+B` / `Cmd+B` | Bold |
| `Ctrl+I` / `Cmd+I` | Italic |
| `Ctrl+U` / `Cmd+U` | Underline |
| `# ` at line start | H1 heading |
| `## ` / `### ` / `#### ` | H2 / H3 / H4 heading |
| `- ` / `* ` | Bullet list |
| `1. ` | Numbered list |
| `> ` | Blockquote |
| `` ```lang `` | Fenced code block |
| `**text**` | Bold inline |
| `_text_` | Italic inline |
| `~~text~~` | Strikethrough inline |
| `` `text` `` | Inline code |
| `[text](url)` | Link |

## Bundle size

Measured with `pnpm build` under Vite 6.4 as of 2026-08-09,
following the `@vela/code-render` lazy-loading landing:

| chunk                                                             |     raw |    gzip |
|:------------------------------------------------------------------|--------:|--------:|
| `index-*.js` (shell — Lexical + @vela/rich-text + code-render core)| 387.6 KB | **122.0 KB** |
| `typescript-*.js` (grammar — lazy, first code block paint)         | 209.0 KB |  17.2 KB |
| `github-dark-*.js` (theme — lazy, first code block paint)          |  11.4 KB |   2.6 KB |
| `wasm-*.js` (Oniguruma WASM — lazy, first code block paint)        | 622.3 KB | 231.2 KB |

Every other Shiki grammar + theme is a distinct lazy chunk under
`dist/assets/`. None download unless a rendered code block asks
for its language.

**Note on the ≤100 KB gzip budget.** The `docs/vela-rich-text-editor.md`
§Success criteria #5 sets the shell target at ≤100 KB gzip. This
demo shell sits at ~122 KB — the tail is Lexical core + its plugin
suite (`@lexical/rich-text` / `@lexical/list` / `@lexical/code`,
which pulls PrismJS with 15 pre-loaded language grammars) plus the
`@vela/rich-text` wrapper. Shiki's contribution to the shell is
~15-18 KB gzip (core + engine bootstrap + `bundledLanguages` +
`bundledThemes` stubs). Further shell reduction requires trimming
`@lexical/code` (drop the PrismJS-driven `NativeCodeNode` from the
default block registry) or hoisting the Lexical plugins behind
lazy routes — both are follow-up landings.

## Files

- [`index.html`](./index.html) - page shell + styling.
- [`src/main.mjs`](./src/main.mjs) - boot logic.
- [`vite.config.mjs`](./vite.config.mjs) - dev server on `:5318`.
