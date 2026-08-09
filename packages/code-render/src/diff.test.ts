// Tests for @vela/code-render/diff.

import { describe, expect, it, beforeEach } from "vitest";
import { diff, _resetDiffHighlighterCache } from "./diff.js";
import { _getCachedLanguages, _getCachedThemes } from "./syntax.js";

beforeEach(() => {
    _resetDiffHighlighterCache();
});

describe("diff — no changes", () => {
    it("emits an empty diff wrapper for identical strings", async () => {
        const html = await diff("hello\n", "hello\n");
        expect(html).toContain("diff-empty");
        expect(html).toContain('data-hunks="0"');
        expect(html).not.toContain("diff-add");
        expect(html).not.toContain("diff-del");
    });
});

describe("diff — single line change", () => {
    it("produces exactly one hunk", async () => {
        const html = await diff("line one\nline two\nline three\n", "line one\nchanged\nline three\n");
        expect(html).toContain('data-hunks="1"');
        expect(html).toContain("diff-hunk");
    });

    it("emits one added line and one removed line", async () => {
        const html = await diff("a\nb\nc\n", "a\nB\nc\n");
        const adds = (html.match(/diff-add/g) ?? []).length;
        const dels = (html.match(/diff-del/g) ?? []).length;
        expect(adds).toBe(1);
        expect(dels).toBe(1);
    });

    it("includes context lines around the change (default context 3)", async () => {
        const before = "a\nb\nc\nd\ne\nf\n";
        const after = "a\nb\nc\nX\ne\nf\n";
        const html = await diff(before, after);
        // Both surrounding lines should render as context.
        expect(html).toMatch(/diff-context[^"]*"[^>]*>[^<]*<span class="diff-line-marker"> <\/span><span class="diff-line-content">c</);
        expect(html).toMatch(/diff-context[^"]*"[^>]*>[^<]*<span class="diff-line-marker"> <\/span><span class="diff-line-content">e</);
    });
});

describe("diff — multi-line change", () => {
    it("groups adjacent changes into a single hunk", async () => {
        const before = "a\nb\nc\nd\ne\n";
        const after = "a\nX\nY\nZ\ne\n";
        const html = await diff(before, after);
        expect(html).toContain('data-hunks="1"');
        const adds = (html.match(/diff-add/g) ?? []).length;
        const dels = (html.match(/diff-del/g) ?? []).length;
        expect(adds).toBe(3);
        expect(dels).toBe(3);
    });

    it("separates distant changes into distinct hunks", async () => {
        const before = Array.from({ length: 30 }, (_, i) => `line ${i + 1}`).join("\n");
        const after = before.replace("line 3", "changed 3").replace("line 27", "changed 27");
        const html = await diff(before, after);
        expect(html).toContain('data-hunks="2"');
    });

    it("emits a hunk header of the form @@ -N,M +N,M @@", async () => {
        const before = "a\nb\nc\nd\ne\n";
        const after = "a\nb\nCHANGED\nd\ne\n";
        const html = await diff(before, after);
        expect(html).toMatch(/@@ -\d+,\d+ \+\d+,\d+ @@/);
    });
});

describe("diff — context parameter", () => {
    it("emits fewer context lines when context: 1", async () => {
        const before = "a\nb\nc\nd\ne\nf\ng\n";
        const after = "a\nb\nc\nX\ne\nf\ng\n";

        const wide = await diff(before, after, { context: 3 });
        const narrow = await diff(before, after, { context: 1 });

        const wideContext = (wide.match(/diff-context/g) ?? []).length;
        const narrowContext = (narrow.match(/diff-context/g) ?? []).length;
        expect(narrowContext).toBeLessThan(wideContext);
    });
});

describe("diff — word-diff mode", () => {
    it("wraps changed words in diff-word-add / diff-word-del spans", async () => {
        const before = "the quick brown fox\n";
        const after = "the quick red fox\n";
        const html = await diff(before, after, { wordDiff: true });
        expect(html).toContain("diff-word-add");
        expect(html).toContain("diff-word-del");
        expect(html).toContain("red");
        expect(html).toContain("brown");
    });

    it("omits word-diff spans by default (line-diff only)", async () => {
        const before = "the quick brown fox\n";
        const after = "the quick red fox\n";
        const html = await diff(before, after);
        expect(html).not.toContain("diff-word-add");
        expect(html).not.toContain("diff-word-del");
    });
});

describe("diff — with syntax highlighting", () => {
    it("composes syntax colours with diff line markers", async () => {
        const before = "const x = 1;\nconst y = 2;\nconst z = 3;\n";
        const after = "const x = 1;\nconst y = 42;\nconst z = 3;\n";
        const html = await diff(before, after, { language: "typescript" });
        expect(html).toContain("diff-add");
        expect(html).toContain("diff-del");
        // Tokens rendered with inline style="color:#...".
        expect(html).toMatch(/style="color:#[0-9a-fA-F]+"/);
    });

    it("falls back to plain text for an unknown language", async () => {
        const html = await diff("a\n", "b\n", { language: "not-a-real-language-xyz" });
        expect(html).toContain("diff-add");
        expect(html).toContain("diff-del");
        expect(html).not.toMatch(/style="color:#/);
    });

    it("supports theme swap for the syntax-highlighted diff", async () => {
        const before = "const x = 1;\nconst y = 2;\n";
        const after = "const x = 1;\nconst y = 42;\n";
        const dark = await diff(before, after, { language: "typescript", theme: "github-dark" });
        const light = await diff(before, after, { language: "typescript", theme: "github-light" });
        expect(dark).not.toEqual(light);
    });
});

describe("diff — HTML safety", () => {
    it("escapes HTML in the source content", async () => {
        const before = "<b>bold</b>\n";
        const after = "<i>italic</i>\n";
        const html = await diff(before, after);
        expect(html).not.toContain("<b>bold</b>");
        expect(html).not.toContain("<i>italic</i>");
        expect(html).toContain("&lt;b&gt;bold&lt;/b&gt;");
        expect(html).toContain("&lt;i&gt;italic&lt;/i&gt;");
    });
});

describe("diff — line number data attributes", () => {
    it("annotates each rendered line with data-old-line and/or data-new-line", async () => {
        const before = "a\nb\nc\n";
        const after = "a\nB\nc\n";
        const html = await diff(before, after);
        expect(html).toContain("data-old-line=");
        expect(html).toContain("data-new-line=");
    });
});

// -----------------------------------------------------------------
// Lazy-load behaviour — shared with syntax.ts
// -----------------------------------------------------------------
//
// The fine-grained-bundle rewrite folded diff.ts's per-hunk syntax
// path into syntax.ts's single per-language / per-theme dynamic-
// import cache. A `diff({ language: "typescript" })` call must
// trigger the same lazy grammar download the `highlight` path uses
// — no separate cache, no re-download.

describe("diff — lazy loading path", () => {
    it("populates the shared language cache when options.language is set", async () => {
        expect(_getCachedLanguages()).not.toContain("rust");
        await diff("fn a() {}\n", "fn b() {}\n", { language: "rust" });
        expect(_getCachedLanguages()).toContain("rust");
    });

    it("populates the shared theme cache when options.language + theme are set", async () => {
        expect(_getCachedThemes()).not.toContain("github-light");
        await diff("const x = 1\n", "const y = 2\n", {
            language: "typescript",
            theme: "github-light",
        });
        expect(_getCachedThemes()).toContain("github-light");
    });

    it("does not load any grammar when options.language is omitted", async () => {
        const langsBefore = [..._getCachedLanguages()];
        await diff("plain a\n", "plain b\n");
        expect(_getCachedLanguages()).toEqual(langsBefore);
    });
});
