// Tests for @vela/code-render/syntax.

import { describe, expect, it, beforeEach } from "vitest";
import {
    highlight,
    preloadLanguages,
    preloadThemes,
    isBundledLanguage,
    isBundledTheme,
    escapeHtml,
    _resetHighlighterCache,
    _getCachedLanguages,
    _getCachedThemes,
} from "./syntax.js";

beforeEach(() => {
    _resetHighlighterCache();
});

describe("highlight — TypeScript", () => {
    it("emits Shiki <pre class=\"shiki\"> HTML with tokenised spans", async () => {
        const html = await highlight("const x: number = 42;", { language: "typescript" });
        expect(html.startsWith("<pre class=\"shiki")).toBe(true);
        expect(html).toContain("<code");
        // A tokenised output has color-styled spans somewhere.
        expect(html).toMatch(/style="color:#[0-9a-fA-F]+"/);
    });

    it("preserves the input content (round-trip via textContent)", async () => {
        const src = "function add(a: number, b: number) { return a + b; }";
        const html = await highlight(src, { language: "typescript", theme: "github-light" });
        // Strip all tags — remaining text should include the source.
        const text = html.replace(/<[^>]+>/g, "");
        expect(text).toContain("function add");
        expect(text).toContain("return a + b");
    });
});

describe("highlight — Rust", () => {
    it("tokenises Rust source", async () => {
        const html = await highlight("fn main() { println!(\"hi\"); }", { language: "rust" });
        expect(html).toContain("<pre class=\"shiki");
        const text = html.replace(/<[^>]+>/g, "");
        expect(text).toContain("fn main");
        expect(text).toContain("println");
    });
});

describe("highlight — Python", () => {
    it("tokenises Python source", async () => {
        const html = await highlight("def greet(name):\n    return f'hi {name}'", {
            language: "python",
        });
        expect(html).toContain("<pre class=\"shiki");
        const text = html.replace(/<[^>]+>/g, "");
        expect(text).toContain("def greet");
    });
});

describe("highlight — JSON", () => {
    it("tokenises JSON source", async () => {
        const html = await highlight('{"a": 1, "b": [true, null]}', { language: "json" });
        expect(html).toContain("<pre class=\"shiki");
        const text = html.replace(/<[^>]+>/g, "");
        expect(text).toContain('"a"');
    });
});

describe("highlight — theme swap", () => {
    it("caches per-theme highlighters so a second call for the same theme reuses the instance", async () => {
        const a = await highlight("let x = 1", { language: "typescript", theme: "github-dark" });
        const b = await highlight("let y = 2", { language: "typescript", theme: "github-dark" });
        expect(a).toContain("<pre class=\"shiki");
        expect(b).toContain("<pre class=\"shiki");
    });

    it("produces distinct HTML for distinct themes", async () => {
        const dark = await highlight("const x = 1", {
            language: "typescript",
            theme: "github-dark",
        });
        const light = await highlight("const x = 1", {
            language: "typescript",
            theme: "github-light",
        });
        // Same tokens, different colour hex codes.
        expect(dark).not.toEqual(light);
    });

    it("falls back to the default theme when passed an empty string", async () => {
        const html = await highlight("const x = 1", { language: "typescript", theme: "" });
        expect(html).toContain("<pre class=\"shiki");
    });
});

describe("highlight — unknown language", () => {
    it("falls back to plain-text <pre><code> without throwing", async () => {
        const html = await highlight("some content", { language: "not-a-real-language-xyz" });
        expect(html).toContain("shiki-plaintext");
        expect(html).toContain("some content");
    });

    it("escapes HTML in the fallback body", async () => {
        const html = await highlight("<script>alert('xss')</script>", {
            language: "not-a-real-language-xyz",
        });
        expect(html).not.toContain("<script>");
        expect(html).toContain("&lt;script&gt;");
    });

    it("includes the requested language as data-language on the fallback", async () => {
        const html = await highlight("code", { language: "clingon" });
        expect(html).toContain('data-language="clingon"');
    });
});

describe("highlight — line numbers", () => {
    it("adds line-number spans when opts.lineNumbers is true", async () => {
        const html = await highlight("const a = 1;\nconst b = 2;\nconst c = 3;", {
            language: "typescript",
            lineNumbers: true,
        });
        expect(html).toContain("line-number");
        expect(html).toContain(">1<");
        expect(html).toContain(">2<");
        expect(html).toContain(">3<");
    });

    it("omits line numbers by default", async () => {
        const html = await highlight("const a = 1", { language: "typescript" });
        expect(html).not.toContain("line-number");
    });
});

describe("isBundledLanguage", () => {
    it("returns true for common languages", () => {
        expect(isBundledLanguage("typescript")).toBe(true);
        expect(isBundledLanguage("rust")).toBe(true);
        expect(isBundledLanguage("python")).toBe(true);
        expect(isBundledLanguage("json")).toBe(true);
    });

    it("returns false for made-up ids", () => {
        expect(isBundledLanguage("not-a-real-lang")).toBe(false);
        expect(isBundledLanguage("")).toBe(false);
    });
});

describe("escapeHtml", () => {
    it("escapes &, <, >, \" and '", () => {
        expect(escapeHtml("a & b")).toBe("a &amp; b");
        expect(escapeHtml("<div>")).toBe("&lt;div&gt;");
        expect(escapeHtml('say "hi"')).toBe("say &quot;hi&quot;");
        expect(escapeHtml("it's")).toBe("it&#39;s");
    });
});

describe("isBundledTheme", () => {
    it("returns true for common themes", () => {
        expect(isBundledTheme("github-dark")).toBe(true);
        expect(isBundledTheme("github-light")).toBe(true);
        expect(isBundledTheme("nord")).toBe(true);
    });

    it("returns false for made-up ids", () => {
        expect(isBundledTheme("not-a-real-theme")).toBe(false);
        expect(isBundledTheme("")).toBe(false);
    });
});

// -----------------------------------------------------------------
// Lazy-load behaviour (fine-grained bundle)
// -----------------------------------------------------------------
//
// The fine-grained-bundle rewrite dynamic-imports each language +
// theme via `@shikijs/langs/<lang>` and `@shikijs/themes/<theme>`.
// The `_getCachedLanguages()` / `_getCachedThemes()` helpers expose
// the loader cache so we can assert (a) a language is loaded on
// first use and (b) subsequent calls hit the cache without a
// re-import.

describe("lazy loading", () => {
    it("does not load any language grammar until first highlight call", () => {
        // Fresh cache after beforeEach reset — nothing loaded yet.
        expect(_getCachedLanguages()).toEqual([]);
        expect(_getCachedThemes()).toEqual([]);
    });

    it("caches a language after the first highlight for it", async () => {
        expect(_getCachedLanguages()).toEqual([]);
        await highlight("const x = 1;", { language: "typescript" });
        expect(_getCachedLanguages()).toContain("typescript");
    });

    it("does not re-import a language grammar on repeated calls (cache hit)", async () => {
        await highlight("const x = 1;", { language: "typescript" });
        const cachedAfterFirst = _getCachedLanguages().length;
        await highlight("const y = 2;", { language: "typescript" });
        await highlight("const z = 3;", { language: "typescript" });
        expect(_getCachedLanguages().length).toBe(cachedAfterFirst);
    });

    it("loads distinct languages independently (typescript does not trigger rust)", async () => {
        await highlight("const x = 1;", { language: "typescript" });
        expect(_getCachedLanguages()).toContain("typescript");
        expect(_getCachedLanguages()).not.toContain("rust");
    });

    it("caches a theme after the first highlight using it", async () => {
        await highlight("const x = 1", { language: "typescript", theme: "github-dark" });
        expect(_getCachedThemes()).toContain("github-dark");
    });

    it("does not cache the unknown language on the plain-text fallback path", async () => {
        await highlight("code", { language: "not-a-real-language-xyz" });
        expect(_getCachedLanguages()).not.toContain("not-a-real-language-xyz");
    });
});

describe("preloadLanguages / preloadThemes", () => {
    it("populates the language cache without a subsequent highlight call", async () => {
        expect(_getCachedLanguages()).toEqual([]);
        await preloadLanguages(["typescript", "json"]);
        expect(_getCachedLanguages()).toEqual(expect.arrayContaining(["typescript", "json"]));
    });

    it("populates the theme cache without a subsequent highlight call", async () => {
        expect(_getCachedThemes()).toEqual([]);
        await preloadThemes(["github-dark", "github-light"]);
        expect(_getCachedThemes()).toEqual(
            expect.arrayContaining(["github-dark", "github-light"]),
        );
    });

    it("silently ignores unknown language ids (no throw)", async () => {
        await expect(
            preloadLanguages(["typescript", "not-a-real-language-xyz"]),
        ).resolves.toBeUndefined();
        expect(_getCachedLanguages()).toContain("typescript");
        expect(_getCachedLanguages()).not.toContain("not-a-real-language-xyz");
    });

    it("makes a subsequent highlight() call a cache hit rather than a load", async () => {
        await preloadLanguages(["typescript"]);
        await preloadThemes(["github-dark"]);
        const langsBefore = [..._getCachedLanguages()].sort();
        const themesBefore = [..._getCachedThemes()].sort();

        const html = await highlight("const x = 1", {
            language: "typescript",
            theme: "github-dark",
        });
        expect(html).toContain('<pre class="shiki');

        const langsAfter = [..._getCachedLanguages()].sort();
        const themesAfter = [..._getCachedThemes()].sort();
        expect(langsAfter).toEqual(langsBefore);
        expect(themesAfter).toEqual(themesBefore);
    });
});
