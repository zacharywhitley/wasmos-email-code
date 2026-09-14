// @vela/code-render — shared types.
//
// The public API is two async functions:
//
//   highlight(code, options) -> Promise<string>   (HTML)
//   diff(before, after, options?) -> Promise<string>   (HTML)
//
// Both return plain HTML strings. Callers inject the result into a
// container element with `.innerHTML` (client-side) or interpolate
// it into a server-rendered template (SSR). The renderer emits
// stable class hooks (`.diff-add`, `.diff-del`, `.diff-context`,
// `.diff-hunk-header`, `.diff-word-add`, `.diff-word-del`) so a
// theme's CSS selects them — no per-page style tag is generated
// beyond Shiki's own token spans.

/**
 * Options for {@link highlight}.
 */
export interface HighlightOptions {
    /**
     * A Shiki bundled language id — e.g. `'typescript'`, `'tsx'`,
     * `'rust'`, `'python'`, `'json'`, `'markdown'`. Unknown ids fall
     * back to a plain-text `<pre><code>` rendering rather than
     * throwing, so a caller pointing at a language Shiki does not
     * bundle degrades gracefully.
     */
    language: string;

    /**
     * A Shiki bundled theme name — e.g. `'github-dark'`,
     * `'github-light'`, `'nord'`, `'dracula'`, `'monokai'`. Default
     * is `'github-dark'`. Unknown themes fall back to `'github-dark'`.
     */
    theme?: string;

    /**
     * When true, prefix every rendered line with a `<span class=
     * "line-number">` element the CSS may absolutely-position in a
     * left gutter. Default false.
     */
    lineNumbers?: boolean;
}

/**
 * Options for {@link diff}.
 */
export interface DiffOptions {
    /**
     * If set, each rendered line runs through Shiki with this
     * language so the diff view carries the same colour palette as
     * a standalone {@link highlight} call. If unset the diff renders
     * as plain-text lines with only the add/del/context class hooks.
     */
    language?: string;

    /**
     * Shiki theme name (see {@link HighlightOptions.theme}). Only
     * consulted when {@link language} is set.
     */
    theme?: string;

    /**
     * How many unchanged lines of context to include around each
     * change. Default 3 — matches `git diff`'s default and jsdiff's
     * `structuredPatch` default.
     */
    context?: number;

    /**
     * When true, paired removed/added line runs get an additional
     * word-level diff pass: unchanged word runs render plainly,
     * added words wrap in `<span class="diff-word-add">`, removed
     * words wrap in `<span class="diff-word-del">`. Default false —
     * a line-level diff is faster and easier to read for most
     * changes; word-diff is opt-in for review interfaces that need
     * intra-line precision.
     */
    wordDiff?: boolean;
}
