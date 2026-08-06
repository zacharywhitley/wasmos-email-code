// Unit tests for the Material bundle remap.
//
// These specs run without any Material or browser plumbing — they
// exercise the pure `remapBundleForMaterial` translation against
// synthetic `ResolvedBundle`s. The Playwright material-parity
// spec covers the end-to-end contract (real theme tokens reaching
// a real <md-filled-button>).
//
// Coverage focuses on the two structural differences from the
// Shoelace remap that live in this adapter:
//
//   1. `tagPerVariant` splits one variant-carrying Vela style
//      onto per-variant Material tags AND clears the variant
//      field so the emitter produces a bare tag selector.
//   2. Most Vela parts drop through the mapping table (Material
//      doesn't expose the atoms), and the empty output style
//      list is the expected shape — the token-alias block does
//      the reach for those atoms, not the bundle remap.

import { describe, expect, it } from "vitest";
import type { ResolvedBundle, ResolvedStyle } from "@wasmos/styling-css";
import { remapBundleForMaterial } from "./adapter.js";
import { MATERIAL_MAP } from "./mapping.js";

function velaButtonStyle(
  variant: string | null,
  part: string = "root",
): ResolvedStyle {
  return {
    component: "vela-button",
    part,
    variant: variant ? ["variant", variant] : null,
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

function velaSelectStyle(part: string): ResolvedStyle {
  return {
    component: "vela-select",
    part,
    variant: ["variant", "default"],
    role: null,
    base: [],
    states: [
      {
        name: "default",
        properties: [
          {
            axis: "surface",
            kind: { tag: "token", name: "color.surface", resolved: "" },
          },
        ],
      },
    ],
    extensions: [],
  };
}

describe("remapBundleForMaterial", () => {
  it("drops vela-button::part(root) — md-*-button has no surface part", () => {
    // The button surface is not part-exposed on any md-*-button
    // variant; the mapping table's `parts` is empty for
    // vela-button, so styles targeting `root` fall through and are
    // reached via the token-alias block instead. The empty output
    // list is the honest Tier-2 shape.
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [velaButtonStyle("primary")],
    };
    const out = remapBundleForMaterial(input);
    expect(out.styles).toHaveLength(0);
  });

  it("maps vela-select::part(root) → md-outlined-select::part(field)", () => {
    // md-outlined-select's `field` part IS exposed (see
    // material-web/select/internal/select.ts:399); this is the
    // one non-empty ::part() mapping in the seed table today.
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [velaSelectStyle("root")],
    };
    const out = remapBundleForMaterial(input);
    expect(out.styles).toHaveLength(1);
    expect(out.styles[0]?.component).toBe("md-outlined-select");
    expect(out.styles[0]?.part).toBe("field");
    // vela-select's mapping doesn't use tagPerVariant, so the
    // variant field passes through unchanged (as opposed to the
    // per-tag button path which nulls it).
    expect(out.styles[0]?.variant).toEqual(["variant", "default"]);
    // Same properties survive — the adapter retargets, doesn't
    // re-implement.
    expect(out.styles[0]?.states).toBe(input.styles[0]?.states);
  });

  it("drops vela-select::part(prefix) — the mapping deliberately omits it", () => {
    // The mapping entry for vela-select only names `root → field`;
    // `prefix` is listed under partsUnreachable with a rationale
    // (md-outlined-select's leading-icon slot inherits its colour
    // from `--md-outlined-field-leading-content-color`, not a
    // ::part()-reachable atom).
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [velaSelectStyle("prefix")],
    };
    const out = remapBundleForMaterial(input);
    expect(out.styles).toHaveLength(0);
  });

  it("drops styles whose component has no mapping entry", () => {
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
    const out = remapBundleForMaterial(input);
    expect(out.styles).toHaveLength(0);
  });

  it("MATERIAL_MAP declares Tier-2 partsUnreachable for un-mapped atoms", () => {
    // Sanity check: the mapping table entries for the atoms the
    // adapter can't reach via ::part() carry a `partsUnreachable`
    // block that names each atom + the reason. A future contributor
    // extending the mapping sees at a glance what's deferred and
    // why; a reviewer sees the tier verdict backed by evidence
    // rather than blank omission.
    const buttonMap = MATERIAL_MAP["vela-button"];
    expect(buttonMap).toBeDefined();
    expect(buttonMap!.parts).toEqual({});
    expect(Object.keys(buttonMap!.partsUnreachable ?? {}).sort()).toEqual([
      "icon",
      "label",
      "root",
      "spinner",
    ]);

    // vela-select is the one entry with a real part reach; its
    // partsUnreachable still names the atoms that DON'T reach so
    // the coverage story stays complete.
    const selectMap = MATERIAL_MAP["vela-select"];
    expect(selectMap).toBeDefined();
    expect(selectMap!.parts).toEqual({ root: "field" });
    expect(Object.keys(selectMap!.partsUnreachable ?? {}).sort()).toEqual([
      "input",
      "prefix",
    ]);
  });

  it("tagPerVariant splits vela-button across md-*-button tags", () => {
    // If a Vela button style ever DOES target a part the mapping
    // table names (a future extension of the entry), tagPerVariant
    // should route it to the variant-appropriate tag AND clear the
    // variant field so the emitter produces `md-filled-button::part(x)`
    // rather than `md-filled-button[variant="primary"]::part(x)`.
    //
    // The seed map's parts entry is empty, so we test this by
    // extending the entry inline with a synthetic mapping.
    const extended = {
      ...MATERIAL_MAP,
      "vela-button": {
        ...MATERIAL_MAP["vela-button"]!,
        parts: { root: "focus-ring" }, // synthetic — not a real Vela peer
      },
    };

    const primary = remapBundleForMaterial(
      {
        themeName: "light",
        themeTokens: {},
        styles: [velaButtonStyle("primary")],
      },
      extended,
    );
    expect(primary.styles).toHaveLength(1);
    expect(primary.styles[0]?.component).toBe("md-filled-button");
    expect(primary.styles[0]?.variant).toBeNull();

    const secondary = remapBundleForMaterial(
      {
        themeName: "light",
        themeTokens: {},
        styles: [velaButtonStyle("secondary")],
      },
      extended,
    );
    expect(secondary.styles[0]?.component).toBe("md-outlined-button");
    expect(secondary.styles[0]?.variant).toBeNull();

    const quiet = remapBundleForMaterial(
      {
        themeName: "light",
        themeTokens: {},
        styles: [velaButtonStyle("quiet")],
      },
      extended,
    );
    expect(quiet.styles[0]?.component).toBe("md-text-button");
    expect(quiet.styles[0]?.variant).toBeNull();

    const destructive = remapBundleForMaterial(
      {
        themeName: "light",
        themeTokens: {},
        styles: [velaButtonStyle("destructive")],
      },
      extended,
    );
    // Destructive falls back to md-filled-button by design — the
    // destructive tint is delivered via the .vela-material-destructive
    // scoped block in the alias CSS, not a distinct tag.
    expect(destructive.styles[0]?.component).toBe("md-filled-button");
    expect(destructive.styles[0]?.variant).toBeNull();
  });

  it("carries base + extensions through unchanged when a style does map", () => {
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [
        {
          ...velaSelectStyle("root"),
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
    const out = remapBundleForMaterial(input);
    expect(out.styles[0]?.base).toHaveLength(1);
    expect(out.styles[0]?.extensions).toHaveLength(1);
  });
});
