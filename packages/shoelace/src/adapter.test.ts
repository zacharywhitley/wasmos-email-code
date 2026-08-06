// Unit tests for the Shoelace bundle remap.
//
// These specs run without any Shoelace or browser plumbing — they
// exercise the pure `remapBundleForShoelace` translation against
// synthetic `ResolvedBundle`s. The Playwright shoelace-parity spec
// covers the end-to-end contract (real theme tokens reaching a real
// <sl-button>).

import { describe, expect, it } from "vitest";
import type { ResolvedBundle, ResolvedStyle } from "@wasmos/styling-css";
import { remapBundleForShoelace } from "./adapter.js";
import { SHOELACE_MAP } from "./mapping.js";

function velaButtonStyle(
  variant: string,
  part: string = "root",
): ResolvedStyle {
  return {
    component: "vela-button",
    part,
    variant: ["variant", variant],
    role: "action.primary",
    base: [],
    states: [
      {
        name: "default",
        properties: [
          {
            axis: "surface",
            kind: { tag: "token", name: "color.accent", resolved: "" },
          },
        ],
      },
    ],
    extensions: [],
  };
}

describe("remapBundleForShoelace", () => {
  it("rewrites vela-button::part(root) → sl-button::part(base)", () => {
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [velaButtonStyle("primary")],
    };
    const out = remapBundleForShoelace(input);
    expect(out.styles).toHaveLength(1);
    expect(out.styles[0]?.component).toBe("sl-button");
    expect(out.styles[0]?.part).toBe("base");
    // Same properties survive the remap — the adapter is a
    // retargeter, not a re-implementer.
    expect(out.styles[0]?.states).toBe(input.styles[0]?.states);
  });

  it("rewrites variant=destructive → variant=danger", () => {
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [velaButtonStyle("destructive")],
    };
    const out = remapBundleForShoelace(input);
    expect(out.styles[0]?.variant).toEqual(["variant", "danger"]);
  });

  it("passes unmapped variant values through unchanged", () => {
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [velaButtonStyle("custom-consumer-variant")],
    };
    const out = remapBundleForShoelace(input);
    expect(out.styles[0]?.variant).toEqual([
      "variant",
      "custom-consumer-variant",
    ]);
  });

  it("drops styles whose component has no mapping", () => {
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [
        {
          ...velaButtonStyle("primary"),
          component: "vela-unmapped-thing",
        },
      ],
    };
    const out = remapBundleForShoelace(input);
    expect(out.styles).toHaveLength(0);
  });

  it("drops styles whose part has no mapping", () => {
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [velaButtonStyle("primary", "not-in-map")],
    };
    const out = remapBundleForShoelace(input);
    expect(out.styles).toHaveLength(0);
  });

  it("maps every declared sl-button part in the seed map", () => {
    // Sanity check: the depth-first sl-button entry must cover
    // root, label, icon, spinner.
    const buttonMap = SHOELACE_MAP["vela-button"];
    expect(buttonMap).toBeDefined();
    expect(Object.keys(buttonMap!.parts).sort()).toEqual([
      "icon",
      "label",
      "root",
      "spinner",
    ]);
  });

  it("carries base + extensions through unchanged", () => {
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [
        {
          ...velaButtonStyle("primary"),
          base: [
            {
              axis: "content",
              kind: {
                tag: "static-token",
                name: "typography.body.m.size",
                resolved: "14px",
              },
            },
          ],
          extensions: [
            {
              backend: "web",
              decls: [
                { key: "css-property", rawValue: "will-change transform" },
              ],
            },
          ],
        },
      ],
    };
    const out = remapBundleForShoelace(input);
    expect(out.styles[0]?.base).toHaveLength(1);
    expect(out.styles[0]?.extensions).toHaveLength(1);
  });
});
