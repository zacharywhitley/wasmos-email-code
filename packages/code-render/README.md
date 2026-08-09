# @vela/code-render

Syntax highlighting + git-diff rendering as a small self-contained
utility package. Two async functions that take text + options and
return an HTML string.

## Motivation

Per [`docs/vela-strategy.md §3 Example 4`](../../docs/vela-strategy.md#example-4-github-repository-viewer--later-phase-3),
the Phase-3 GitHub-viewer rewrite is blocked on two components
called out explicitly as "adaptable from OSS libraries; not blocking":
a **diff renderer** and a **syntax highlighter**. This package ships
both as pure functions so the GitHub-viewer landing (whenever it
starts) can drop them in without also having to make library-choice
decisions mid-flight.

The two APIs are pure: `(text, options) -> HTML`. No state, no
capability, no cross-language boundary — hence no `wasmos:code-render`
WIT interface. If a future demo needs to call this from a wasm-hosted
component, wrap the JS at the boundary.

## API

### `highlight(code, options): Promise<string>`

Highlight a code snippet with [Shiki](https://shiki.style/). Returns
an HTML string (Shiki's `<pre class="shiki">...</pre>` shell).

```ts
import { highlight } from "@vela/code-render";

const html = await highlight("const x: number = 42;", {
    language: "typescript",
    theme: "github-dark",
});
document.querySelector("#code")!.innerHTML = html;
```

Options:

| field | type | default | notes |
| --- | --- | --- | --- |
| `language` | `string` | *(required)* | Shiki bundled language id — e.g. `'typescript'`, `'tsx'`, `'rust'`, `'python'`, `'json'`. Unknown ids fall back to plain-text `<pre><code>` without throwing. |
| `theme` | `string?` | `'github-dark'` | Shiki bundled theme name. Unknown themes fall back to the default. |
| `lineNumbers` | `boolean?` | `false` | Adds `<span class="line-number">` inside each Shiki `.line` span for CSS-positionable gutter numbering. |

### `diff(before, after, options?): Promise<string>`

Render a unified diff between two source strings using jsdiff (the
[`diff`](https://www.npmjs.com/package/diff) package) for hunk
extraction and a small custom HTML emitter. Optionally syntax-
highlights each hunk if `options.language` is set.

```ts
import { diff } from "@vela/code-render";

const html = await diff(beforeSource, afterSource, {
    language: "typescript",
    context: 3,
    wordDiff: true,
});
document.querySelector("#diff")!.innerHTML = html;
```

Options:

| field | type | default | notes |
| --- | --- | --- | --- |
| `language` | `string?` | *(none)* | If set, each rendered line runs through Shiki. Composes with the diff class hooks. |
| `theme` | `string?` | `'github-dark'` | Only consulted when `language` is set. |
| `context` | `number?` | `3` | Unchanged lines of context around each change. Matches `git diff`. |
| `wordDiff` | `boolean?` | `false` | Adds intra-line word-level highlighting for paired removed/added runs. Opt-in — line-diff alone is faster and easier to read for most changes. |

Emitted class hooks (styling layer selects them, no inline colours):

- `.diff` — outer wrapper, includes `data-hunks="N"` attr.
- `.diff-hunk` — one per hunk.
- `.diff-hunk-header` — `@@ -N,M +N,M @@` marker line.
- `.diff-line` — every content row.
- `.diff-add`, `.diff-del`, `.diff-context` — line kind.
- `.diff-line-marker` — the `+` / `-` / space glyph column.
- `.diff-line-content` — the text after the marker.
- `.diff-word-add`, `.diff-word-del` — word-diff word runs (only
  emitted when `wordDiff: true`).

Each `.diff-line` carries `data-old-line` and/or `data-new-line`
attributes for the source-side line index, so review-UI overlays
(anchors, comment threads, per-line selection) can hang off those
without reparsing the rendered HTML.

## Choice of libraries

Two decisions worth calling out:

**Syntax highlighting: [Shiki v1](https://shiki.style/) over Prism.**
Shiki uses VSCode's TextMate grammars and themes, so a source file
renders the same way an editor does — full precision on obscure token
boundaries, no hand-maintained regex families. It's slower than
Prism at first-run (grammars ship as JSON, themes as JSON), but
tree-shakable per language and per theme, SSR-safe (all APIs are
async), and produces per-token `<span style="color:#...">` output
that composes cleanly with a diff renderer's class hooks. Prism
would have been smaller but lower-fidelity; the "GitHub-viewer must
be recognisably GitHub" bar tilts toward Shiki.

**Diff rendering: jsdiff (`diff@^7`) + custom renderer, not `diff2html`.**
`diff2html` ships its own opinionated CSS + template shape, which
fights a theme-first rendering pipeline. jsdiff is a pure
`(before, after) -> Change[]` computation with `structuredPatch` for
unified-diff-shape hunks; the ~150 LOC renderer here emits HTML with
stable class hooks and nothing else. The styling layer owns the
appearance.

## Tree-shaking

Import from a subpath to keep the bundle scoped to what you use:

```ts
// Just syntax highlighting — no jsdiff, no diff.ts.
import { highlight } from "@vela/code-render/syntax";

// Just diff rendering — pulls jsdiff, but the diff module only pulls
// Shiki when `options.language` is set at call time.
import { diff } from "@vela/code-render/diff";
```

Shiki v1 ships each language grammar and theme as an individual
lazy-loaded module. The highlighter cache in `syntax.ts` starts one
Shiki instance per theme and calls `loadLanguage()` on first use of
each language, so a page rendering three languages in one theme loads
one theme + three grammars, once each.

For an even smaller bundle, a caller can import Shiki's fine-grained
`bundledLanguages` / `bundledThemes` maps and pass a pre-loaded
`Highlighter` in future revisions. Today the package handles the
lazy loading itself.

## SSR

All public APIs are async because Shiki's grammar + theme init is
async. A server can await the calls at render time:

```ts
// A hypothetical server-side view.
const [codeHtml, diffHtml] = await Promise.all([
    highlight(fileContent, { language: "typescript" }),
    diff(oldRevision, newRevision, { language: "typescript", wordDiff: true }),
]);
return renderTemplate({ codeHtml, diffHtml });
```

Nothing touches `document` or `window` — the package works under
Node, happy-dom, or a real browser identically.

## Theming

Two theme-swap dimensions:

1. **Syntax theme** — swap `options.theme` between `github-dark`,
   `github-light`, `nord`, etc. Shiki produces different per-token
   `<span style="color:...">` colours; a fresh call under a new
   theme replaces the highlighted HTML.
2. **Diff structural theme** — the `.diff-add` / `.diff-del` /
   `.diff-context` class hooks are what a CSS theme selects to paint
   the row backgrounds, gutter, hunk headers, etc. This composes at
   the styling layer, mirroring the [D-011 chart-palette-roles pattern](../../docs/styling-ir/roles.md#chart-palette).
   The renderer never inlines a background colour or border style.

Convenience: `DEFAULT_THEMES` exports a curated list a UI theme
picker can render without enumerating Shiki's full bundled surface.

## Worked example

Two versions of the same TypeScript function, rendered as both a
standalone highlight and a word-diff:

```ts
import { highlight, diff } from "@vela/code-render";

const before = `
export function greet(name: string): string {
    return "Hello, " + name + "!";
}
`.trimStart();

const after = `
export function greet(name: string): string {
    return \`Hello, \${name}!\`;
}
`.trimStart();

const [codeHtml, diffHtml] = await Promise.all([
    highlight(after, { language: "typescript", theme: "github-dark" }),
    diff(before, after, { language: "typescript", wordDiff: true }),
]);

document.querySelector("#code")!.innerHTML = codeHtml;
document.querySelector("#diff")!.innerHTML = diffHtml;
```

See `examples/code-render-demo/` for a runnable version.

## Verification

```sh
pnpm -F @vela/code-render build       # clean tsc
pnpm -F @vela/code-render test        # 30+ tests across syntax + diff
pnpm -F @vela/code-render typecheck   # tsc --noEmit
```

## Where this sits

Lowest of the tier ladder — a pure utility package. Higher-level
callers (a `<vela-file-view>` component, a `<vela-diff-view>` custom
element, or the future GitHub-viewer Phase-3 landing) compose these
functions with their own layout, capability wiring, and reactivity.
