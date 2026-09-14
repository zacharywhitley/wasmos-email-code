// Runtime specs: register bundles / themes, apply them, swap themes.
// Runs under happy-dom.

import { beforeEach, describe, expect, it } from "vitest";
import type { ResolvedBundle, Theme } from "@wasmos/styling-css";
import {
  __resetForTests,
  applyBundle,
  getCurrentTheme,
  registerBundle,
  registerTheme,
  setTheme,
} from "./index.js";

const BUNDLE: ResolvedBundle = {
  themeName: "light",
  themeTokens: {},
  styles: [
    {
      component: "vela-button",
      part: "root",
      variant: null,
      role: "action.primary",
      base: [],
      states: [
        {
          name: "default",
          properties: [
            {
              axis: "surface",
              kind: { tag: "token", name: "color.accent", resolved: "#2563eb" },
            },
          ],
        },
      ],
      extensions: [],
    },
  ],
};

const LIGHT: Theme = {
  name: "light",
  tokens: { "color.accent": "#2563eb" },
};

const DARK: Theme = {
  name: "dark",
  tokens: { "color.accent": "#3b82f6" },
};

beforeEach(() => {
  document.head.innerHTML = "";
  document.body.innerHTML = "";
  __resetForTests();
});

describe("styling runtime", () => {
  it("applies a bundle by injecting a host + rule <style> pair", () => {
    registerTheme(LIGHT);
    registerBundle("core", BUNDLE);
    applyBundle("core");
    const styleEls = document.querySelectorAll("style[data-vela-bundle]");
    expect(styleEls.length).toBe(2);
    const host = document.querySelector('style[data-vela-bundle="core-host"]');
    expect(host?.textContent).toContain("--vela-color-accent: #2563eb;");
  });

  it("setTheme rewrites the host block only", () => {
    registerTheme(LIGHT);
    registerTheme(DARK);
    registerBundle("core", BUNDLE);
    applyBundle("core");
    const ruleBefore =
      document.querySelector('style[data-vela-bundle="core-rules"]')
        ?.textContent ?? "";
    expect(setTheme("dark")).toBe(true);
    const host = document.querySelector('style[data-vela-bundle="core-host"]');
    expect(host?.textContent).toContain("--vela-color-accent: #3b82f6;");
    // Rule block is byte-identical after theme swap.
    const ruleAfter =
      document.querySelector('style[data-vela-bundle="core-rules"]')
        ?.textContent ?? "";
    expect(ruleAfter).toBe(ruleBefore);
  });

  it("setTheme returns false for an unknown theme", () => {
    registerTheme(LIGHT);
    registerBundle("core", BUNDLE);
    applyBundle("core");
    expect(setTheme("nonesuch")).toBe(false);
    expect(getCurrentTheme()).toBe("light");
  });

  it("getCurrentTheme reflects the first registered theme when none is picked", () => {
    registerTheme(LIGHT);
    expect(getCurrentTheme()).toBe("light");
  });

  it("re-registering a bundle then re-applying reuses the style elements", () => {
    registerTheme(LIGHT);
    registerBundle("core", BUNDLE);
    applyBundle("core");
    const firstHost = document.querySelector(
      'style[data-vela-bundle="core-host"]',
    );
    applyBundle("core");
    const secondHost = document.querySelector(
      'style[data-vela-bundle="core-host"]',
    );
    expect(firstHost).toBe(secondHost);
    expect(document.querySelectorAll("style[data-vela-bundle]").length).toBe(2);
  });
});
