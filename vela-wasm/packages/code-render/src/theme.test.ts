// Tests for @vela/code-render/theme.

import { describe, expect, it } from "vitest";
import { DEFAULT_THEME, DEFAULT_THEMES, resolveTheme } from "./theme.js";

describe("DEFAULT_THEMES", () => {
    it("includes github-dark + github-light as a light/dark pair", () => {
        expect(DEFAULT_THEMES).toContain("github-dark");
        expect(DEFAULT_THEMES).toContain("github-light");
    });

    it("is frozen (immutable public list)", () => {
        expect(Object.isFrozen(DEFAULT_THEMES)).toBe(true);
    });
});

describe("resolveTheme", () => {
    it("falls back to DEFAULT_THEME for undefined / empty / whitespace", () => {
        expect(resolveTheme(undefined)).toBe(DEFAULT_THEME);
        expect(resolveTheme("")).toBe(DEFAULT_THEME);
        expect(resolveTheme("   ")).toBe(DEFAULT_THEME);
    });

    it("returns the caller-provided name when non-empty", () => {
        expect(resolveTheme("nord")).toBe("nord");
        expect(resolveTheme("dracula")).toBe("dracula");
    });
});
