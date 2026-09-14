// Unit tests for the Shoelace bundle remap.
//
// These specs run without any Shoelace or browser plumbing — they
// exercise the pure `remapBundleForShoelace` translation against
// synthetic `ResolvedBundle`s. The Playwright shoelace-parity spec
// covers the end-to-end contract (real theme tokens reaching a real
// <sl-button>).

import { describe, expect, it } from "vitest";
import type {
  ResolvedBundle,
  ResolvedStyle,
  Theme,
} from "@wasmos/styling-css";
import { emit } from "@wasmos/styling-css";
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

  // ---------------------------------------------------------------
  // Second-pass mapping coverage.
  //
  // These tests exercise the newly-mapped Shoelace parts that only
  // became reachable once <vela-dialog>, <vela-input>, <vela-select>,
  // and <vela-checkbox> shipped their part surfaces. For each
  // second-pass entry we:
  //   1. build a synthetic Vela style targeting the Vela-side part,
  //   2. remap through the adapter,
  //   3. run the CSS backend end-to-end and assert the produced CSS
  //      is non-empty AND references the expected Shoelace selector.
  //
  // Non-empty CSS is the acceptance-criterion the brief spells out:
  // it proves the mapping table wires the Vela source to a real
  // ::part() rule the CSS backend will emit into the page.
  // ---------------------------------------------------------------

  /** Minimal theme with the two tokens every synthetic style below
   * references. Keeps each test self-contained. */
  function themeFor(...tokenNames: string[]): Theme {
    const tokens: Record<string, string> = {};
    for (const name of tokenNames) tokens[name] = "#123456";
    return { name: "test", tokens };
  }

  /**
   * Build a synthetic Vela style — one axis, one state, one token —
   * for the given component + part. Enough for the CSS backend to
   * emit at least one declaration on the mapped ::part() selector.
   */
  function velaStyle(
    component: string,
    part: string,
    tokenName: string,
  ): ResolvedStyle {
    return {
      component,
      part,
      variant: null,
      role: null,
      base: [],
      states: [
        {
          name: "default",
          properties: [
            {
              axis: "surface",
              kind: { tag: "token", name: tokenName, resolved: "" },
            },
          ],
        },
      ],
      extensions: [],
    };
  }

  /**
   * End-to-end: Vela style → remap → CSS. Returns the CSS string so
   * each spec can assert on it. `themeToken` is the token name each
   * synthetic style references — the CSS backend needs the theme to
   * contain it so the host block emits its custom-property.
   */
  function emitViaAdapter(
    component: string,
    part: string,
    themeToken: string,
  ): string {
    const bundle: ResolvedBundle = {
      themeName: "light",
      themeTokens: {},
      styles: [velaStyle(component, part, themeToken)],
    };
    const remapped = remapBundleForShoelace(bundle);
    return emit(remapped, themeFor(themeToken)).css;
  }

  describe("second-pass: vela-dialog", () => {
    it("maps scrim → sl-dialog::part(overlay) with non-empty CSS", () => {
      const css = emitViaAdapter("vela-dialog", "scrim", "color.scrim");
      expect(css).toContain("sl-dialog::part(overlay)");
      expect(css.trim().length).toBeGreaterThan(0);
    });

    it("keeps the first-pass surface → panel mapping intact", () => {
      const css = emitViaAdapter("vela-dialog", "surface", "color.surface");
      expect(css).toContain("sl-dialog::part(panel)");
    });

    it("does not emit a rule for the unmapped header-actions Shoelace part", () => {
      // Vela's dialog has no header-actions part, so remapping any
      // Vela dialog style must not accidentally target it.
      const bundle: ResolvedBundle = {
        themeName: "light",
        themeTokens: {},
        styles: [
          velaStyle("vela-dialog", "header", "color.surface"),
          velaStyle("vela-dialog", "close-button", "color.surface"),
        ],
      };
      const css = emit(
        remapBundleForShoelace(bundle),
        themeFor("color.surface"),
      ).css;
      expect(css).not.toContain("::part(header-actions)");
    });
  });

  describe("second-pass: vela-input", () => {
    it("maps label → sl-input::part(form-control-label) with non-empty CSS", () => {
      const css = emitViaAdapter("vela-input", "label", "color.text-secondary");
      expect(css).toContain("sl-input::part(form-control-label)");
      expect(css.trim().length).toBeGreaterThan(0);
    });

    it("maps field → sl-input::part(input)", () => {
      const css = emitViaAdapter("vela-input", "field", "color.surface");
      expect(css).toContain("sl-input::part(input)");
    });

    it("maps description → sl-input::part(form-control-help-text) with non-empty CSS", () => {
      // Unblocked by the second-batch role addition text.help
      // (docs/styling-ir/roles.md). Vela's <vela-input> `description`
      // part carries text.help; Shoelace's form-control-help-text
      // is the target ::part() the label under a control resolves to.
      const css = emitViaAdapter(
        "vela-input",
        "description",
        "color.text-help",
      );
      expect(css).toContain("sl-input::part(form-control-help-text)");
      expect(css.trim().length).toBeGreaterThan(0);
    });

    it("does not map error to a distinct Shoelace part (collapsed with help)", () => {
      // Even though text.error is a real seed role now, Shoelace
      // renders help + error on the SAME part surface
      // (form-control-help-text switches to the error variant when
      // data-user-invalid is set). Mapping `error` here would emit
      // a second rule against the same selector, so the entry stays
      // omitted intentionally; the error tone reaches through the
      // alias block's --sl-color-danger-* redirect.
      expect(SHOELACE_MAP["vela-input"]?.parts).not.toHaveProperty("error");
    });

    it("does not synthesise a clear-button rule (deferred pending role)", () => {
      // The mapping table intentionally does not carry a Vela peer
      // for Shoelace's clear-button — inventing one would require a
      // new role in the 44-role catalog. Guard against a future
      // regression that would silently wire an unrelated part.
      expect(SHOELACE_MAP["vela-input"]?.parts).not.toHaveProperty(
        "clear-button",
      );
      const partValues = Object.values(SHOELACE_MAP["vela-input"]!.parts);
      expect(partValues).not.toContain("clear-button");
    });
  });

  describe("second-pass: vela-select", () => {
    it("maps label → sl-select::part(form-control-label) with non-empty CSS", () => {
      const css = emitViaAdapter(
        "vela-select",
        "label",
        "color.text-secondary",
      );
      expect(css).toContain("sl-select::part(form-control-label)");
      expect(css.trim().length).toBeGreaterThan(0);
    });

    it("maps description → sl-select::part(form-control-help-text) via text.help", () => {
      // Parallels the sl-input description mapping, unblocked by the
      // same second-batch role addition (text.help).
      const css = emitViaAdapter(
        "vela-select",
        "description",
        "color.text-help",
      );
      expect(css).toContain("sl-select::part(form-control-help-text)");
      expect(css.trim().length).toBeGreaterThan(0);
    });

    it("does not emit rules for listbox / tags (both intentionally deferred)", () => {
      // vela-select has no listbox or tags Vela peer; the mapping
      // must not accidentally target either Shoelace part. Note:
      // the chip.* role triple landed in the seed catalog's
      // second batch, but the tags mapping is still deferred because
      // <vela-select> declares no chip peer part today.
      const partValues = Object.values(SHOELACE_MAP["vela-select"]!.parts);
      expect(partValues).not.toContain("listbox");
      expect(partValues).not.toContain("tags");
      expect(partValues).not.toContain("tag");
    });
  });

  describe("second-pass: vela-chip", () => {
    it("maps root → sl-tag::part(base) with non-empty CSS", () => {
      const css = emitViaAdapter("vela-chip", "root", "color.chip-background");
      expect(css).toContain("sl-tag::part(base)");
      expect(css.trim().length).toBeGreaterThan(0);
    });

    it("maps label → sl-tag::part(content)", () => {
      const css = emitViaAdapter("vela-chip", "label", "color.chip-text");
      expect(css).toContain("sl-tag::part(content)");
    });

    it("maps remove-button → sl-tag::part(remove-button)", () => {
      // Same part name on both sides. The rule still needs to emit
      // through the adapter path because it establishes the
      // component + variant grouping the CSS backend uses to scope
      // the selector.
      const css = emitViaAdapter(
        "vela-chip",
        "remove-button",
        "color.chip-text",
      );
      expect(css).toContain("sl-tag::part(remove-button)");
    });

    it("rewrites variant=error → variant=danger", () => {
      // Shoelace's sl-tag vocabulary has no `error`; the closest peer
      // is `danger`. Parallels the sl-button `destructive → danger`
      // rewrite.
      const input: ResolvedBundle = {
        themeName: "light",
        themeTokens: {},
        styles: [
          {
            component: "vela-chip",
            part: "root",
            variant: ["variant", "error"],
            role: "status.error",
            base: [],
            states: [
              {
                name: "default",
                properties: [
                  {
                    axis: "surface",
                    kind: { tag: "role", id: "status.error", resolved: "#dc2626" },
                  },
                ],
              },
            ],
            extensions: [],
          },
        ],
      };
      const out = remapBundleForShoelace(input);
      expect(out.styles[0]?.variant).toEqual(["variant", "danger"]);
    });

    it("rewrites variant=info → variant=primary", () => {
      const input: ResolvedBundle = {
        themeName: "light",
        themeTokens: {},
        styles: [
          {
            component: "vela-chip",
            part: "root",
            variant: ["variant", "info"],
            role: "status.info",
            base: [],
            states: [
              {
                name: "default",
                properties: [
                  {
                    axis: "surface",
                    kind: { tag: "role", id: "status.info", resolved: "#2563eb" },
                  },
                ],
              },
            ],
            extensions: [],
          },
        ],
      };
      const out = remapBundleForShoelace(input);
      expect(out.styles[0]?.variant).toEqual(["variant", "primary"]);
    });

    it("neutral / success / warning identity-map through to sl-tag", () => {
      for (const value of ["neutral", "success", "warning"]) {
        const input: ResolvedBundle = {
          themeName: "light",
          themeTokens: {},
          styles: [
            {
              component: "vela-chip",
              part: "root",
              variant: ["variant", value],
              role: null,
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
                  ],
                },
              ],
              extensions: [],
            },
          ],
        };
        const out = remapBundleForShoelace(input);
        expect(out.styles[0]?.variant).toEqual(["variant", value]);
      }
    });

    it("sl-select's tag__* parts stay reachable through the vela-chip → sl-tag entry", () => {
      // sl-select renders one <sl-tag> per selected value in
      // multi-select mode. A document-level `sl-tag::part(base)`
      // rule reaches those inner tags via the standard part-boundary
      // piercing rule, so no separate tag__* entry on the sl-select
      // mapping is needed. This test guards the intent by ensuring
      // the sl-tag mapping exists AND the sl-select entry
      // deliberately does NOT double-map tag__* (which would emit
      // redundant rules).
      expect(SHOELACE_MAP["vela-chip"]).toBeDefined();
      expect(SHOELACE_MAP["vela-chip"]?.tagName).toBe("sl-tag");
      const selectParts = Object.values(
        SHOELACE_MAP["vela-select"]!.parts,
      );
      expect(selectParts).not.toContain("tag__base");
      expect(selectParts).not.toContain("tag__content");
      expect(selectParts).not.toContain("tag__remove-button");
    });
  });

  describe("second-pass: vela-checkbox", () => {
    it("maps checkmark → sl-checkbox::part(checked-icon) with non-empty CSS", () => {
      const css = emitViaAdapter(
        "vela-checkbox",
        "checkmark",
        "color.on-accent",
      );
      expect(css).toContain("sl-checkbox::part(checked-icon)");
      expect(css.trim().length).toBeGreaterThan(0);
    });

    it("maps box → sl-checkbox::part(control) (moved off `root`)", () => {
      const css = emitViaAdapter("vela-checkbox", "box", "color.accent");
      expect(css).toContain("sl-checkbox::part(control)");
    });

    it("no longer maps root → control now that vela-checkbox declares a `box` part", () => {
      // The mapping used `root → control` before <vela-checkbox>
      // declared its box/checkmark parts. Confirm the second-pass
      // move — a Vela style on `root` must no longer target the
      // checkbox's control square.
      const css = emitViaAdapter("vela-checkbox", "root", "color.surface");
      expect(css).not.toContain("::part(control)");
    });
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
