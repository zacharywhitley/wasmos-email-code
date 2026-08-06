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
  it("drops vela-button::part(root) directly but emits token seeders for md-*-button", () => {
    // The button surface is not part-exposed on any md-*-button
    // variant; the mapping table's `parts` is empty for
    // vela-button, so no style targeting `root` maps to a real
    // Material part. The honest Tier-2 shape is that the alias
    // block reaches those atoms instead.
    //
    // The remap still emits per-tag "token seeder" styles so the
    // CSS backend generates a host block on each md-* target tag
    // carrying the referenced --vela-* custom properties — the
    // alias block's var(--vela-*) chain needs SOMETHING with
    // those tokens on the tag for the cascade to resolve.
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [velaButtonStyle("primary")],
    };
    const out = remapBundleForMaterial(input);
    // No direct remap output (parts empty) — only seeders.
    expect(
      out.styles.filter((s) => s.part !== "vela-tokens").length,
    ).toBe(0);
    // One seeder per unique target tag: default md-filled-button
    // plus every tagPerVariant value (md-outlined-button,
    // md-text-button). The `destructive` variant also targets
    // md-filled-button so it doesn't add a new tag.
    const seederTags = new Set(
      out.styles
        .filter((s) => s.part === "vela-tokens")
        .map((s) => s.component),
    );
    expect(seederTags.has("md-filled-button")).toBe(true);
    expect(seederTags.has("md-outlined-button")).toBe(true);
    expect(seederTags.has("md-text-button")).toBe(true);
    // Every seeder pulls in the color.accent token the input
    // referenced — its host block will emit --vela-color-accent.
    for (const s of out.styles.filter((s) => s.part === "vela-tokens")) {
      const tokens = s.states[0]!.properties.map((p) =>
        p.kind.tag === "token" || p.kind.tag === "static-token"
          ? p.kind.name
          : "",
      );
      expect(tokens).toContain("color.accent");
    }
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
    // One real remap + one seeder for md-outlined-select.
    const real = out.styles.filter((s) => s.part !== "vela-tokens");
    expect(real).toHaveLength(1);
    expect(real[0]?.component).toBe("md-outlined-select");
    expect(real[0]?.part).toBe("field");
    // vela-select's mapping doesn't use tagPerVariant, so the
    // variant field passes through unchanged (as opposed to the
    // per-tag button path which nulls it).
    expect(real[0]?.variant).toEqual(["variant", "default"]);
    // Same properties survive — the adapter retargets, doesn't
    // re-implement.
    expect(real[0]?.states).toBe(input.styles[0]?.states);
  });

  it("drops vela-select::part(prefix) — the mapping deliberately omits it", () => {
    // The mapping entry for vela-select only names `root → field`;
    // `prefix` is listed under partsUnreachable with a rationale.
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [velaSelectStyle("prefix")],
    };
    const out = remapBundleForMaterial(input);
    // No real remap output; only a seeder for md-outlined-select
    // (since vela-select is still in the mapping, its token
    // references still need to reach the target tag's host block).
    expect(
      out.styles.filter((s) => s.part !== "vela-tokens"),
    ).toHaveLength(0);
  });

  it("drops styles whose component has no mapping entry", () => {
    // A component with no mapping entry contributes neither to
    // remapped styles NOR to token seeders (there's no target tag
    // to seed).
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
    // the coverage story stays complete. The second-batch role
    // additions (text.help / text.error) don't unblock any new
    // Material parts — supporting-text still reaches through the
    // token-alias block — so the description + error atoms land
    // in partsUnreachable alongside input + prefix.
    const selectMap = MATERIAL_MAP["vela-select"];
    expect(selectMap).toBeDefined();
    expect(selectMap!.parts).toEqual({ root: "field" });
    expect(Object.keys(selectMap!.partsUnreachable ?? {}).sort()).toEqual([
      "description",
      "error",
      "input",
      "prefix",
    ]);
  });

  it("MATERIAL_MAP declares vela-input's supporting-text atoms as token-reached", () => {
    // Sanity: the description + error atoms have the right rationale
    // pointing at the supporting-text-color aliases the token-aliases
    // block redirects at --vela-color-text-help / --vela-color-text-error.
    const inputMap = MATERIAL_MAP["vela-input"];
    expect(inputMap).toBeDefined();
    expect(inputMap!.parts).toEqual({});
    const unreachable = inputMap!.partsUnreachable ?? {};
    expect(Object.keys(unreachable).sort()).toEqual([
      "description",
      "error",
      "field",
      "input",
      "prefix",
      "root",
      "suffix",
    ]);
    // Cross-reference: the rationale text names the token the alias
    // block uses. Not a strict string-equality check — the intent
    // is to catch a rationale that drifts away from the alias block.
    expect(unreachable.description).toMatch(/supporting-text-color/);
    expect(unreachable.error).toMatch(/error-supporting-text-color/);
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

    // Helper: find the first real (non-seeder) style.
    const real = (b: ResolvedBundle) =>
      b.styles.find((s) => s.part !== "vela-tokens");

    const primary = remapBundleForMaterial(
      {
        themeName: "light",
        themeTokens: {},
        styles: [velaButtonStyle("primary")],
      },
      extended,
    );
    expect(real(primary)?.component).toBe("md-filled-button");
    expect(real(primary)?.variant).toBeNull();

    const secondary = remapBundleForMaterial(
      {
        themeName: "light",
        themeTokens: {},
        styles: [velaButtonStyle("secondary")],
      },
      extended,
    );
    expect(real(secondary)?.component).toBe("md-outlined-button");
    expect(real(secondary)?.variant).toBeNull();

    const quiet = remapBundleForMaterial(
      {
        themeName: "light",
        themeTokens: {},
        styles: [velaButtonStyle("quiet")],
      },
      extended,
    );
    expect(real(quiet)?.component).toBe("md-text-button");
    expect(real(quiet)?.variant).toBeNull();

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
    expect(real(destructive)?.component).toBe("md-filled-button");
    expect(real(destructive)?.variant).toBeNull();
  });

  it("vela-chip seeds token-alias hosts on md-assist-chip", () => {
    // vela-chip's mapping entry maps every variant onto md-assist-chip
    // via tagPerVariant. The mapping's `parts` is empty (Material
    // chip atoms reach through the token-alias block), so no
    // direct remap output should exist; but a seeder must be
    // emitted so the alias block's var(--vela-color-chip-*) chain
    // has a host with those tokens on md-assist-chip.
    const input: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [
        {
          component: "vela-chip",
          part: "root",
          variant: ["variant", "neutral"],
          role: "chip.background",
          base: [],
          states: [
            {
              name: "default",
              properties: [
                {
                  axis: "surface",
                  kind: {
                    tag: "token",
                    name: "color.chip-background",
                    resolved: "",
                  },
                },
                {
                  axis: "content",
                  kind: {
                    tag: "token",
                    name: "color.chip-text",
                    resolved: "",
                  },
                },
              ],
            },
          ],
          extensions: [],
        },
      ],
    };
    const out = remapBundleForMaterial(input);
    // No direct remap (parts empty).
    expect(out.styles.filter((s) => s.part !== "vela-tokens").length).toBe(0);
    // Every seeder should target md-assist-chip.
    const seederTags = new Set(
      out.styles
        .filter((s) => s.part === "vela-tokens")
        .map((s) => s.component),
    );
    expect(seederTags.has("md-assist-chip")).toBe(true);
    // The chip token references reach the seeder's properties so the
    // CSS backend emits --vela-color-chip-* on the md-assist-chip
    // host block.
    const seederTokens = out.styles
      .filter((s) => s.part === "vela-tokens")
      .flatMap((s) =>
        s.states[0]!.properties.map((p) =>
          p.kind.tag === "token" || p.kind.tag === "static-token"
            ? p.kind.name
            : "",
        ),
      );
    expect(seederTokens).toContain("color.chip-background");
    expect(seederTokens).toContain("color.chip-text");
  });

  it("MATERIAL_MAP declares vela-chip with Tier-2 partsUnreachable", () => {
    const chipMap = MATERIAL_MAP["vela-chip"];
    expect(chipMap).toBeDefined();
    // Parts empty — same posture as vela-button / vela-dialog.
    expect(chipMap!.parts).toEqual({});
    // partsUnreachable covers every declared Vela chip part so a
    // future contributor sees at a glance which atoms are token-
    // reached vs. genuinely absent from Material.
    expect(Object.keys(chipMap!.partsUnreachable ?? {}).sort()).toEqual([
      "icon",
      "label",
      "remove-button",
      "root",
    ]);
    // Every variant should route to md-assist-chip today (input-chip
    // is available to consumers who reach for it directly, but the
    // adapter routes vela-chip's variant vocabulary at assist-chip
    // — the general-purpose Material peer).
    expect(chipMap!.tagPerVariant).toBeDefined();
    for (const value of Object.values(chipMap!.tagPerVariant!)) {
      expect(value).toBe("md-assist-chip");
    }
    // The remove-button rationale calls out the input-chip trailing
    // icon token (bound by the alias block) — cross-reference the
    // alias block's tokens to catch drift.
    expect(chipMap!.partsUnreachable!["remove-button"]).toMatch(
      /trailing-icon-color/,
    );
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
    const real = out.styles.find((s) => s.part !== "vela-tokens");
    expect(real?.base).toHaveLength(1);
    expect(real?.extensions).toHaveLength(1);
  });
});
