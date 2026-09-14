// examples/code-render-demo — worked example for @vela/code-render.
//
// Two panels driven by the two public functions:
//
//   highlight(code, {language, theme})       — left panel
//   diff(before, after, {language, wordDiff}) — right panel
//
// Both fixtures are hardcoded strings representing two versions of
// the same greet() function. The change is:
//
//   - string concatenation with "+" and quotes
//   + template literal with ${...}
//
// so the word-diff highlights the operator + delimiter changes
// intra-line, not a whole-line replacement.

import { diff, highlight, preloadLanguages, preloadThemes } from "@vela/code-render";

const before = `export function greet(name: string): string {
    if (!name) {
        return "Hello, stranger!";
    }
    return "Hello, " + name + "!";
}
`;

const after = `export function greet(name: string, exclaim = true): string {
    if (!name) {
        return exclaim ? \`Hello, stranger!\` : \`Hello, stranger.\`;
    }
    return exclaim ? \`Hello, \${name}!\` : \`Hello, \${name}.\`;
}
`;

const codeEl = document.getElementById("code");
const diffEl = document.getElementById("diff");
const statusEl = document.getElementById("status");

function setStatus(msg) {
    if (statusEl) statusEl.textContent = msg;
}

async function boot() {
    setStatus("loading Shiki grammars…");

    // Warm the cache for the languages + themes this demo actually
    // uses. Both are known at boot; the preload runs the dynamic
    // imports in parallel with the first `highlight()` /  `diff()`
    // call rather than serializing them behind it. New in this
    // landing — the fine-grained-bundle rewrite of `@vela/code-render`
    // exposes the loader cache through `preloadLanguages` /
    // `preloadThemes` for consumers who know their surface up front.
    await Promise.all([
        preloadLanguages(["typescript"]),
        preloadThemes(["github-dark"]),
    ]);

    const [codeHtml, diffHtml] = await Promise.all([
        highlight(after, {
            language: "typescript",
            theme: "github-dark",
            lineNumbers: false,
        }),
        diff(before, after, {
            language: "typescript",
            theme: "github-dark",
            context: 3,
            wordDiff: true,
        }),
    ]);

    codeEl.innerHTML = codeHtml;
    diffEl.innerHTML = diffHtml;

    setStatus(
        `ready · @vela/code-render composed highlight() + diff() into two panels. ` +
            `Diff hunks: ${(diffHtml.match(/diff-hunk"/g) ?? []).length}, ` +
            `added lines: ${(diffHtml.match(/diff-add"/g) ?? []).length}, ` +
            `removed lines: ${(diffHtml.match(/diff-del"/g) ?? []).length}.`,
    );
}

boot().catch((err) => {
    console.error(err);
    setStatus(`boot failed: ${err?.message ?? String(err)}`);
});
