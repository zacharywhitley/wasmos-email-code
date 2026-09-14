// Golden-output tests for the CSS backend. Feeds a hand-authored
// ResolvedBundle mirror of the paper-compile vela-button and asserts
// on the emitted CSS shape. Byte-determinism is asserted by
// re-running the emit twice and comparing the strings.

import { describe, expect, it } from "vitest";
import { emit, tokenToVar } from "./index.js";
import type { ResolvedBundle, Theme } from "./types.js";

const BUTTON_BUNDLE: ResolvedBundle = {
  themeName: "light",
  themeTokens: {},
  styles: [
    {
      component: "vela-button",
      part: "root",
      variant: ["variant", "primary"],
      role: "action.primary",
      base: [
        {
          axis: "surface",
          kind: {
            tag: "static-token",
            name: "radius.control",
            resolved: "6px",
          },
        },
        {
          axis: "content",
          kind: {
            tag: "static-token",
            name: "typography.body.m.family",
            resolved: "system-ui, sans-serif",
          },
        },
        {
          axis: "content",
          kind: {
            tag: "static-token",
            name: "typography.body.m.size",
            resolved: "14px",
          },
        },
      ],
      states: [
        {
          name: "default",
          properties: [
            {
              axis: "surface",
              kind: { tag: "token", name: "color.accent", resolved: "#2563eb" },
            },
            {
              axis: "content",
              kind: {
                tag: "token",
                name: "color.on-accent",
                resolved: "#ffffff",
              },
            },
            { axis: "border", kind: { tag: "literal", value: "none" } },
            {
              axis: "elevation",
              kind: {
                tag: "token",
                name: "elevation.raised",
                resolved: "0 1px 2px rgba(0,0,0,0.06)",
              },
            },
          ],
        },
        {
          name: "hover",
          properties: [
            {
              axis: "surface",
              kind: {
                tag: "token",
                name: "color.accent-hover",
                resolved: "#1d4ed8",
              },
            },
          ],
        },
        {
          name: "focus-visible",
          properties: [
            {
              axis: "focus",
              kind: { tag: "role", id: "focus.strong", resolved: "#1e3a8a" },
            },
          ],
        },
        {
          name: "disabled",
          properties: [
            {
              axis: "opacity",
              kind: {
                tag: "token",
                name: "opacity.disabled",
                resolved: "0.5",
              },
            },
            { axis: "interaction", kind: { tag: "literal", value: "blocked" } },
          ],
        },
      ],
      extensions: [],
    },
  ],
};

const LIGHT_THEME: Theme = {
  name: "light",
  tokens: {
    "color.accent": "#2563eb",
    "color.accent-hover": "#1d4ed8",
    "color.on-accent": "#ffffff",
    "color.surface": "#ffffff",
    "radius.control": "6px",
    "opacity.disabled": "0.5",
    "elevation.raised": "0 1px 2px rgba(0,0,0,0.06)",
    "typography.body.m.family": "system-ui, sans-serif",
    "typography.body.m.size": "14px",
    "typography.body.m.weight": "500",
    "typography.body.m.line-height": "1.5",
    "motion.standard.duration": "120ms",
    "motion.standard.easing": "cubic-bezier(0.2, 0, 0.2, 1)",
    "focus.strong.width": "3px",
    "focus.strong.offset": "2px",
  },
};

describe("styling-css emit", () => {
  it("emits a host block with the theme's referenced tokens", () => {
    const { hostBlock } = emit(BUTTON_BUNDLE, LIGHT_THEME);
    expect(hostBlock).toContain("vela-button {");
    expect(hostBlock).toContain("--vela-color-accent: #2563eb;");
    expect(hostBlock).toContain("--vela-color-accent-hover: #1d4ed8;");
    expect(hostBlock).toContain("--vela-color-on-accent: #ffffff;");
    expect(hostBlock).toContain("--vela-opacity-disabled: 0.5;");
    expect(hostBlock).toContain("--vela-motion-standard-duration: 120ms;");
  });

  it("emits a ::part(root) rule with token references", () => {
    const { ruleBlock } = emit(BUTTON_BUNDLE, LIGHT_THEME);
    expect(ruleBlock).toContain(
      "vela-button[variant=\"primary\"]::part(root) {",
    );
    expect(ruleBlock).toContain("background: var(--vela-color-accent);");
    expect(ruleBlock).toContain("color: var(--vela-color-on-accent);");
    expect(ruleBlock).toContain("border: none;");
  });

  it("emits an auto-generated transition on state.default", () => {
    const { ruleBlock } = emit(BUTTON_BUNDLE, LIGHT_THEME);
    expect(ruleBlock).toContain("transition:");
    expect(ruleBlock).toContain(
      "var(--vela-motion-standard-duration) var(--vela-motion-standard-easing)",
    );
  });

  it("emits :hover and [data-vela-state] both", () => {
    const { ruleBlock } = emit(BUTTON_BUNDLE, LIGHT_THEME);
    expect(ruleBlock).toContain(
      "vela-button[variant=\"primary\"]:hover::part(root)",
    );
    expect(ruleBlock).toContain(
      'vela-button[variant="primary"][data-vela-state~="hover"]::part(root)',
    );
    expect(ruleBlock).toContain("background: var(--vela-color-accent-hover);");
  });

  it("emits focus-visible with outline synthesis from theme tokens", () => {
    const { ruleBlock } = emit(BUTTON_BUNDLE, LIGHT_THEME);
    expect(ruleBlock).toContain(":focus-visible::part(root)");
    expect(ruleBlock).toContain(
      "outline: var(--vela-focus-strong-width) solid var(--vela-role-focus-strong)",
    );
    expect(ruleBlock).toContain("outline-offset: var(--vela-focus-strong-offset);");
  });

  it("emits disabled with pointer-events + cursor", () => {
    const { ruleBlock } = emit(BUTTON_BUNDLE, LIGHT_THEME);
    expect(ruleBlock).toContain(":disabled::part(root)");
    expect(ruleBlock).toContain("opacity: var(--vela-opacity-disabled);");
    expect(ruleBlock).toContain("pointer-events: none;");
    expect(ruleBlock).toContain("cursor: not-allowed;");
  });

  it("is byte-deterministic for the same input", () => {
    const first = emit(BUTTON_BUNDLE, LIGHT_THEME).css;
    const second = emit(BUTTON_BUNDLE, LIGHT_THEME).css;
    expect(first).toBe(second);
  });

  it("tokenToVar slugifies dotted paths", () => {
    expect(tokenToVar("color.accent")).toBe("--vela-color-accent");
    expect(tokenToVar("typography.body.m.family")).toBe(
      "--vela-typography-body-m-family",
    );
  });
});
