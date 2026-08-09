// @vela/code-render — syntax highlighting via Shiki.
//
// Public surface is one async function: `highlight(code, options) ->
// Promise<string>`. Returns an HTML string starting with a
// `<pre class="shiki ...">` shell (Shiki's own output). Callers inject
// into a container with `.innerHTML`.
//
// Shiki is async-init: the first call per (theme) pair creates a
// highlighter instance and loads the initial language grammar. The
// highlighter is cached per theme, and subsequent calls with new
// languages incrementally `loadLanguage()` into the same instance.
// This means a page highlighting five languages in one theme pays
// the cost of five language loads + one theme load, once each.
//
// Unknown languages fall back to a plain-text `<pre><code>` shell
// without throwing. Callers pointing at an obscure language see a
// readable but unstyled block rather than a hard failure.

import {
    bundledLanguages,
    createHighlighter,
    type BundledLanguage,
    type BundledTheme,
    type Highlighter,
} from "shiki";

import type { HighlightOptions } from "./types.js";
import { resolveTheme } from "./theme.js";

// -----------------------------------------------------------------
// Highlighter cache
// -----------------------------------------------------------------
//
// Keyed by theme name — one Shiki instance per theme, grown by
// `loadLanguage()` on demand. Storing the Promise (not the resolved
// value) collapses concurrent first-hit calls to a single init.
const highlighterCache = new Map<string, Promise<Highlighter>>();

/**
 * Reset the highlighter cache. Test-only — production code never
 * needs to evict.
 * @internal
 */
export function _resetHighlighterCache(): void {
    highlighterCache.clear();
}

async function getHighlighterFor(theme: string, language: string): Promise<Highlighter> {
    let cached = highlighterCache.get(theme);
    if (!cached) {
        cached = createHighlighter({
            themes: [theme as BundledTheme],
            langs: isBundledLanguage(language) ? [language as BundledLanguage] : [],
        });
        highlighterCache.set(theme, cached);
    }
    const h = await cached;
    if (isBundledLanguage(language) && !h.getLoadedLanguages().includes(language)) {
        await h.loadLanguage(language as BundledLanguage);
    }
    return h;
}

/**
 * Cheap membership check against Shiki's bundled languages record.
 * Referencing `bundledLanguages` pulls the metadata map only — each
 * value is a lazy dynamic import, so the actual grammar is loaded
 * later by `createHighlighter` / `loadLanguage`.
 */
export function isBundledLanguage(name: string): boolean {
    return Object.prototype.hasOwnProperty.call(bundledLanguages, name);
}

// -----------------------------------------------------------------
// Public API
// -----------------------------------------------------------------

/**
 * Highlight `code` for `options.language` using Shiki. Returns an
 * HTML string. Unknown languages fall back to a plain-text
 * `<pre><code>` rendering.
 */
export async function highlight(code: string, options: HighlightOptions): Promise<string> {
    const theme = resolveTheme(options.theme);
    const { language, lineNumbers = false } = options;

    if (!isBundledLanguage(language)) {
        return plainTextFallback(code, language, lineNumbers);
    }

    let html: string;
    try {
        const h = await getHighlighterFor(theme, language);
        html = h.codeToHtml(code, {
            lang: language as BundledLanguage,
            theme: theme as BundledTheme,
        });
    } catch {
        // Shiki rejected the theme (or a transient load failure).
        // Fall back to plain text rather than propagate — a
        // highlight call should never break the surrounding page.
        return plainTextFallback(code, language, lineNumbers);
    }

    if (lineNumbers) {
        html = injectLineNumbers(html);
    }
    return html;
}

// -----------------------------------------------------------------
// Fallback + line numbers
// -----------------------------------------------------------------

function plainTextFallback(code: string, language: string, lineNumbers: boolean): string {
    const escaped = escapeHtml(code);
    const langAttr = escapeAttr(language);
    if (!lineNumbers) {
        return `<pre class="shiki shiki-plaintext" data-language="${langAttr}"><code>${escaped}</code></pre>`;
    }
    const lines = escaped.split("\n");
    const numbered = lines
        .map(
            (line, i) =>
                `<span class="line"><span class="line-number">${i + 1}</span>${line}</span>`,
        )
        .join("\n");
    return `<pre class="shiki shiki-plaintext" data-language="${langAttr}"><code>${numbered}</code></pre>`;
}

/**
 * Shiki emits `<span class="line">...</span>` for each source line.
 * A caller opting in to line numbers gets a small `<span class="line-
 * number">` prefix inside each line so the styling layer can absolute-
 * position it in a gutter (or leave it inline for a text-only view).
 */
function injectLineNumbers(html: string): string {
    let n = 0;
    return html.replace(/<span class="line">/g, () => {
        n += 1;
        return `<span class="line"><span class="line-number">${n}</span>`;
    });
}

// -----------------------------------------------------------------
// HTML escaping
// -----------------------------------------------------------------

export function escapeHtml(text: string): string {
    return text
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/"/g, "&quot;")
        .replace(/'/g, "&#39;");
}

function escapeAttr(text: string): string {
    // Same rules as escapeHtml — attribute values quoted with `"`.
    return escapeHtml(text);
}
