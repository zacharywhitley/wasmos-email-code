// @vela/code-render — syntax highlighting via Shiki's fine-grained
// bundle.
//
// Public surface is one async function: `highlight(code, options) ->
// Promise<string>`. Returns an HTML string starting with a
// `<pre class="shiki ...">` shell (Shiki's own output). Callers inject
// into a container with `.innerHTML`.
//
// **Fine-grained bundle.** The module imports:
//
//   - `createHighlighterCore` from `shiki/core` + the Oniguruma
//     engine from `shiki/engine/oniguruma` with a lazy WASM
//     import (`import('shiki/wasm')`). The engine JS bootstrap is
//     ~15 KB gzip in the shell; the WASM binary (~230 KB gzip)
//     becomes its own lazy chunk fetched on first `highlight()`.
//   - `bundledLanguages` from `shiki/langs` +  `bundledThemes`
//     from `shiki/themes` — small Records whose values are static
//     `() => import('@shikijs/langs/<name>')` /
//     `import('@shikijs/themes/<name>')` arrow functions. Rollup /
//     Vite emits one lazy chunk per resolvable target; a page
//     highlighting only TypeScript downloads one grammar + one
//     theme + the core shell.
//
// Contrast to the previous shape (`import { codeToHtml } from
// "shiki"`) which pulled `bundle-full.mjs`: the per-language
// chunking existed there too, but the shell path dragged in the
// `createHighlighter` + `codeToHtml` singleton-shorthand wrappers
// on top of the core. The `shiki/core` entry drops those
// wrappers. The `preloadLanguages` / `preloadThemes` escape
// hatches ride on the same load-promise cache so consumers who
// know their needs can warm the cache at boot.
//
// Consumers who want a smaller first-paint delivery (at the cost
// of ~18 KB gzip added to the shell) can swap to the JavaScript
// regex engine: `import { createJavaScriptRegexEngine } from
// "shiki/engine/javascript"` — it compiles each grammar's
// Oniguruma patterns to native JS regexes at load time via
// `oniguruma-to-es`, avoiding the WASM lazy chunk entirely. See
// `docs/vela-rich-text-editor.md` for the trade-off measurements.
//
// Unknown languages fall back to a plain-text `<pre><code>` shell
// without throwing. Callers pointing at an obscure language see a
// readable but unstyled block rather than a hard failure.

import {
    createHighlighterCore,
    type HighlighterCore,
} from "shiki/core";
import { createOnigurumaEngine } from "shiki/engine/oniguruma";
import { bundledLanguages } from "shiki/langs";
import { bundledThemes } from "shiki/themes";

import type { HighlightOptions } from "./types.js";
import { DEFAULT_THEME, resolveTheme } from "./theme.js";

// -----------------------------------------------------------------
// Bundled-id membership
// -----------------------------------------------------------------
//
// `shiki/langs` + `shiki/themes` expose `bundledLanguages` +
// `bundledThemes` — Records whose values are static
// `() => import('@shikijs/langs/<name>')` /
// `import('@shikijs/themes/<name>')` arrow functions. Rollup /
// Vite emits one lazy chunk per resolvable target, so referencing
// the Record ships the stubs (~10 KB gzip combined) but no
// grammar / theme payload. Membership answers a plain property
// lookup on the Record.

function isBundledLangKey(name: string): boolean {
    return Object.prototype.hasOwnProperty.call(bundledLanguages, name);
}

function isBundledThemeKey(name: string): boolean {
    return Object.prototype.hasOwnProperty.call(bundledThemes, name);
}

// -----------------------------------------------------------------
// Highlighter + loader caches
// -----------------------------------------------------------------
//
// One shared `HighlighterCore` grown by `loadLanguage()` /
// `loadTheme()` on demand. Storing the Promise (not the resolved
// value) collapses concurrent first-hit calls to a single init.
//
// Per-language + per-theme load promises collapse concurrent loads
// of the same grammar / theme into one dynamic import.

let highlighterPromise: Promise<HighlighterCore> | null = null;
const languageLoads = new Map<string, Promise<void>>();
const themeLoads = new Map<string, Promise<void>>();

function getHighlighter(): Promise<HighlighterCore> {
    if (!highlighterPromise) {
        highlighterPromise = createHighlighterCore({
            themes: [],
            langs: [],
            // Lazy Oniguruma WASM: `import('shiki/wasm')` is a
            // static specifier Rollup / Vite code-splits into its
            // own chunk. The shell carries only Shiki's ~15 KB
            // gzip JS bootstrap for the engine; the ~230 KB gzip
            // WASM binary streams on the first `highlight()`
            // alongside the first language grammar.
            engine: createOnigurumaEngine(import("shiki/wasm")),
        });
    }
    return highlighterPromise;
}

/**
 * Register a Shiki language grammar via its static lazy-import
 * stub. Returns a Promise that resolves once the grammar is loaded
 * onto the highlighter, or `null` for ids that are not bundled —
 * the caller (`highlight`) is responsible for the plain-text
 * fallback.
 *
 * Because each value in `bundledLanguages` is a static
 * `() => import('@shikijs/langs/<name>')` arrow, Rollup / Vite
 * emits one lazy chunk per language automatically. A page
 * highlighting only TypeScript pays for exactly one grammar
 * download at first use.
 */
function loadLanguage(language: string): Promise<void> | null {
    if (!isBundledLangKey(language)) return null;
    let p = languageLoads.get(language);
    if (!p) {
        p = (async () => {
            const importer = (bundledLanguages as Record<string, () => Promise<unknown>>)[language];
            if (!importer) return;
            const mod = (await importer()) as { default: unknown };
            const highlighter = await getHighlighter();
            await highlighter.loadLanguage(
                mod.default as Parameters<HighlighterCore["loadLanguage"]>[0],
            );
        })();
        languageLoads.set(language, p);
    }
    return p;
}

/**
 * Register a Shiki theme via its static lazy-import stub. Returns
 * a Promise that resolves once the theme is loaded onto the
 * highlighter, or `null` for unknown theme ids — the caller falls
 * back to `DEFAULT_THEME`.
 */
function loadTheme(theme: string): Promise<void> | null {
    if (!isBundledThemeKey(theme)) return null;
    let p = themeLoads.get(theme);
    if (!p) {
        p = (async () => {
            const importer = (bundledThemes as Record<string, () => Promise<unknown>>)[theme];
            if (!importer) return;
            const mod = (await importer()) as { default: unknown };
            const highlighter = await getHighlighter();
            await highlighter.loadTheme(
                mod.default as Parameters<HighlighterCore["loadTheme"]>[0],
            );
        })();
        themeLoads.set(theme, p);
    }
    return p;
}

// -----------------------------------------------------------------
// Preloading escape hatches
// -----------------------------------------------------------------

/**
 * Preload one or more Shiki language grammars into the highlighter
 * cache. A caller that knows its language set up front (a docs site
 * that only renders TypeScript + Rust, a code-review tool with a
 * fixed language ladder) can warm the cache at boot so the first
 * `highlight()` call for one of those languages does not pay for a
 * dynamic-import round trip.
 *
 * Unknown language ids are silently ignored — a preload never
 * throws, matching `highlight`'s never-fail contract.
 *
 * ```ts
 * import { preloadLanguages } from "@vela/code-render";
 * await preloadLanguages(["typescript", "json"]);
 * // Later:
 * const html = await highlight(src, { language: "typescript" });
 * ```
 */
export async function preloadLanguages(
    langs: readonly string[],
): Promise<void> {
    await Promise.all(langs.map((l) => loadLanguage(l) ?? Promise.resolve()));
}

/**
 * Preload one or more Shiki themes into the highlighter cache.
 * Mirror of `preloadLanguages`.
 *
 * ```ts
 * import { preloadThemes } from "@vela/code-render";
 * await preloadThemes(["github-dark", "github-light"]);
 * ```
 */
export async function preloadThemes(
    themes: readonly string[],
): Promise<void> {
    await Promise.all(themes.map((t) => loadTheme(t) ?? Promise.resolve()));
}

// -----------------------------------------------------------------
// Public API
// -----------------------------------------------------------------

/**
 * Highlight `code` for `options.language` using Shiki. Returns an
 * HTML string. Unknown languages fall back to a plain-text
 * `<pre><code>` rendering.
 */
export async function highlight(
    code: string,
    options: HighlightOptions,
): Promise<string> {
    const requested = resolveTheme(options.theme);
    const theme = isBundledThemeKey(requested) ? requested : DEFAULT_THEME;
    const { language, lineNumbers = false } = options;

    if (!isBundledLangKey(language)) {
        return plainTextFallback(code, language, lineNumbers);
    }

    let html: string;
    try {
        const [, , highlighter] = await Promise.all([
            loadLanguage(language),
            loadTheme(theme),
            getHighlighter(),
        ]);
        html = highlighter.codeToHtml(code, {
            lang: language,
            theme: theme,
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
// Loader introspection + reset helpers
// -----------------------------------------------------------------

/**
 * Reset the highlighter cache. Test-only — production code never
 * needs to evict.
 * @internal
 */
export function _resetHighlighterCache(): void {
    highlighterPromise = null;
    languageLoads.clear();
    themeLoads.clear();
}

/**
 * Language ids currently cached (loaded or in-flight). Test-only
 * introspection so a spec can assert lazy-load behaviour without
 * mocking the dynamic import itself.
 * @internal
 */
export function _getCachedLanguages(): string[] {
    return [...languageLoads.keys()];
}

/**
 * Theme names currently cached (loaded or in-flight). Test-only
 * introspection sibling to `_getCachedLanguages()`.
 * @internal
 */
export function _getCachedThemes(): string[] {
    return [...themeLoads.keys()];
}

/**
 * Cheap membership check against Shiki's `bundledLanguages`
 * Record. Answers before any dynamic import fires; unknown ids
 * skip straight to `plainTextFallback`.
 */
export function isBundledLanguage(name: string): boolean {
    return isBundledLangKey(name);
}

/**
 * Membership check against Shiki's `bundledThemes` Record.
 * Answers before any dynamic import fires; unknown ids fall back
 * to `DEFAULT_THEME`.
 */
export function isBundledTheme(name: string): boolean {
    return isBundledThemeKey(name);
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

// -----------------------------------------------------------------
// Shared loader hook for the diff module
// -----------------------------------------------------------------
//
// `diff.ts` needs the same lazy-load path for its per-hunk syntax
// tokens. Rather than duplicate the cache + import wiring, it goes
// through this hook — the loader is package-private, not part of
// the public surface.

/** @internal used by `diff.ts` — returns a ready HighlighterCore
 *  with the given language + theme loaded, or `null` if either is
 *  unknown. */
export async function _getHighlighterWithLangTheme(
    language: string,
    theme: string,
): Promise<HighlighterCore | null> {
    if (!isBundledLangKey(language)) return null;
    const themeName = isBundledThemeKey(theme) ? theme : DEFAULT_THEME;
    try {
        const [, , highlighter] = await Promise.all([
            loadLanguage(language),
            loadTheme(themeName),
            getHighlighter(),
        ]);
        return highlighter;
    } catch {
        return null;
    }
}
