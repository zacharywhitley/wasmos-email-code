// @vela/code-render — diff rendering via jsdiff + a small custom
// HTML emitter.
//
// Public surface is one async function: `diff(before, after,
// options?) -> Promise<string>`. Returns a unified-diff HTML block
// with stable class hooks:
//
//   .diff              — outer <div> wrapping the whole render
//   .diff-hunk         — one <div> per hunk
//   .diff-hunk-header  — @@ -N,M +N,M @@ marker line
//   .diff-line         — every content line
//   .diff-add          — added line ("+" prefix)
//   .diff-del          — removed line ("-" prefix)
//   .diff-context      — unchanged surrounding line (" " prefix)
//   .diff-line-marker  — the "+", "-", " " glyph column
//   .diff-line-content — the actual line text (post-marker)
//   .diff-word-add     — an added word run (word-diff mode)
//   .diff-word-del     — a removed word run (word-diff mode)
//
// The CSS in the consuming page selects these classes to colour the
// diff. Nothing here inlines a colour — a theme swap composes at the
// styling layer (matches the D-011 chart-palette pattern).

import { diffWordsWithSpace, structuredPatch, type Change } from "diff";
import type { ThemedToken } from "shiki";

import type { DiffOptions } from "./types.js";
import { resolveTheme } from "./theme.js";
import { escapeHtml, isBundledLanguage } from "./syntax.js";
import { createHighlighter, type BundledLanguage, type BundledTheme } from "shiki";

// -----------------------------------------------------------------
// Highlighter cache — parallel to syntax.ts. Kept separate so the
// diff module can be tree-shaken away when a page only wants
// standalone `highlight()`.
// -----------------------------------------------------------------
const diffHighlighterCache = new Map<string, Promise<import("shiki").Highlighter>>();

/** @internal — test-only. */
export function _resetDiffHighlighterCache(): void {
    diffHighlighterCache.clear();
}

async function getDiffHighlighter(
    theme: string,
    language: string,
): Promise<import("shiki").Highlighter> {
    let cached = diffHighlighterCache.get(theme);
    if (!cached) {
        cached = createHighlighter({
            themes: [theme as BundledTheme],
            langs: isBundledLanguage(language) ? [language as BundledLanguage] : [],
        });
        diffHighlighterCache.set(theme, cached);
    }
    const h = await cached;
    if (isBundledLanguage(language) && !h.getLoadedLanguages().includes(language)) {
        await h.loadLanguage(language as BundledLanguage);
    }
    return h;
}

// -----------------------------------------------------------------
// Public API
// -----------------------------------------------------------------

/**
 * Render a unified-diff HTML block between `before` and `after`.
 */
export async function diff(
    before: string,
    after: string,
    options: DiffOptions = {},
): Promise<string> {
    const context = options.context ?? 3;
    const wordDiff = options.wordDiff ?? false;
    const theme = resolveTheme(options.theme);
    const language = options.language;

    const patch = structuredPatch("before", "after", before, after, "", "", { context });

    if (patch.hunks.length === 0) {
        // Nothing changed — emit an empty diff wrapper the CSS
        // can style ("no changes" placeholder) or hide.
        return `<div class="diff diff-empty" data-hunks="0"></div>`;
    }

    // Per-line tokens for syntax highlighting composition. Only
    // computed when a language is requested — otherwise we render
    // escaped plain text.
    let beforeTokens: ThemedToken[][] | undefined;
    let afterTokens: ThemedToken[][] | undefined;
    if (language && isBundledLanguage(language)) {
        try {
            const h = await getDiffHighlighter(theme, language);
            beforeTokens = h.codeToTokens(before, {
                lang: language as BundledLanguage,
                theme: theme as BundledTheme,
            }).tokens;
            afterTokens = h.codeToTokens(after, {
                lang: language as BundledLanguage,
                theme: theme as BundledTheme,
            }).tokens;
        } catch {
            // Syntax highlighting is best-effort. On failure we
            // fall through to escaped plain-text rendering below.
            beforeTokens = undefined;
            afterTokens = undefined;
        }
    }

    const parts: string[] = [];
    parts.push(`<div class="diff" data-hunks="${patch.hunks.length}">`);

    for (const hunk of patch.hunks) {
        parts.push(`<div class="diff-hunk">`);
        parts.push(
            `<div class="diff-hunk-header">${escapeHtml(
                `@@ -${hunk.oldStart},${hunk.oldLines} +${hunk.newStart},${hunk.newLines} @@`,
            )}</div>`,
        );

        // Walk the hunk lines, tracking source-side line indices so
        // syntax-highlighted tokens can be looked up by position.
        let oldIdx = hunk.oldStart; // 1-based
        let newIdx = hunk.newStart;
        const lines = hunk.lines;

        for (let i = 0; i < lines.length; i++) {
            const line = lines[i] ?? "";
            const marker = line.charAt(0);
            const content = line.slice(1);

            if (marker === "\\") {
                // "\ No newline at end of file" — skip; the diff
                // shape is still valid without it in our rendering.
                continue;
            }

            if (wordDiff && marker === "-" && lines[i + 1]?.charAt(0) === "+") {
                // Paired removed / added run — apply word-diff.
                // Collect all consecutive "-" then all consecutive "+"
                // so a multi-line change is word-diffed as a block.
                const dels: string[] = [];
                while (i < lines.length && lines[i]?.charAt(0) === "-") {
                    dels.push((lines[i] ?? "").slice(1));
                    i++;
                }
                const adds: string[] = [];
                while (i < lines.length && lines[i]?.charAt(0) === "+") {
                    adds.push((lines[i] ?? "").slice(1));
                    i++;
                }
                i--; // outer for-loop increments; step back one
                const delBlock = dels.join("\n");
                const addBlock = adds.join("\n");
                const changes = diffWordsWithSpace(delBlock, addBlock);
                parts.push(renderWordDiffBlock(changes, dels.length, adds.length, oldIdx, newIdx));
                oldIdx += dels.length;
                newIdx += adds.length;
                continue;
            }

            if (marker === "-") {
                parts.push(
                    renderLine(
                        "del",
                        content,
                        oldIdx,
                        undefined,
                        beforeTokens?.[oldIdx - 1],
                    ),
                );
                oldIdx++;
            } else if (marker === "+") {
                parts.push(
                    renderLine(
                        "add",
                        content,
                        undefined,
                        newIdx,
                        afterTokens?.[newIdx - 1],
                    ),
                );
                newIdx++;
            } else {
                // Context line (space prefix or empty).
                parts.push(
                    renderLine(
                        "context",
                        content,
                        oldIdx,
                        newIdx,
                        // Prefer beforeTokens for context — either
                        // side works since the line is unchanged.
                        beforeTokens?.[oldIdx - 1] ?? afterTokens?.[newIdx - 1],
                    ),
                );
                oldIdx++;
                newIdx++;
            }
        }

        parts.push(`</div>`);
    }

    parts.push(`</div>`);
    return parts.join("");
}

// -----------------------------------------------------------------
// Line rendering
// -----------------------------------------------------------------

type LineKind = "add" | "del" | "context";

function renderLine(
    kind: LineKind,
    content: string,
    oldNo: number | undefined,
    newNo: number | undefined,
    tokens: ThemedToken[] | undefined,
): string {
    const marker = kind === "add" ? "+" : kind === "del" ? "-" : " ";
    const inner = tokens ? renderTokens(tokens) : escapeHtml(content);
    return (
        `<div class="diff-line diff-${kind}"` +
        (oldNo !== undefined ? ` data-old-line="${oldNo}"` : "") +
        (newNo !== undefined ? ` data-new-line="${newNo}"` : "") +
        `>` +
        `<span class="diff-line-marker">${marker}</span>` +
        `<span class="diff-line-content">${inner}</span>` +
        `</div>`
    );
}

/**
 * Emit `<span style="color:...">` for each Shiki token on a line.
 * The color comes directly from the loaded theme; a theme swap
 * composes because the caller re-runs `diff()` under the new theme.
 */
function renderTokens(tokens: ThemedToken[]): string {
    let out = "";
    for (const t of tokens) {
        const color = t.color ?? "";
        const style = color ? ` style="color:${color}"` : "";
        out += `<span${style}>${escapeHtml(t.content)}</span>`;
    }
    return out;
}

// -----------------------------------------------------------------
// Word-diff rendering
// -----------------------------------------------------------------

function renderWordDiffBlock(
    changes: Change[],
    delLineCount: number,
    addLineCount: number,
    oldStart: number,
    newStart: number,
): string {
    // Build the del + add block strings from the word-level changes,
    // wrapping added / removed word runs in class-hooked spans. Then
    // split each block back into per-line diff rows so line-based
    // CSS still applies.
    let delHtml = "";
    let addHtml = "";
    for (const c of changes) {
        const escaped = escapeHtml(c.value);
        if (c.added) {
            addHtml += `<span class="diff-word-add">${escaped}</span>`;
        } else if (c.removed) {
            delHtml += `<span class="diff-word-del">${escaped}</span>`;
        } else {
            delHtml += escaped;
            addHtml += escaped;
        }
    }

    const parts: string[] = [];

    const delRows = delHtml.split("\n").slice(0, delLineCount);
    for (let i = 0; i < delRows.length; i++) {
        const row = delRows[i] ?? "";
        parts.push(
            `<div class="diff-line diff-del" data-old-line="${oldStart + i}">` +
                `<span class="diff-line-marker">-</span>` +
                `<span class="diff-line-content">${row}</span>` +
                `</div>`,
        );
    }

    const addRows = addHtml.split("\n").slice(0, addLineCount);
    for (let i = 0; i < addRows.length; i++) {
        const row = addRows[i] ?? "";
        parts.push(
            `<div class="diff-line diff-add" data-new-line="${newStart + i}">` +
                `<span class="diff-line-marker">+</span>` +
                `<span class="diff-line-content">${row}</span>` +
                `</div>`,
        );
    }

    return parts.join("");
}
