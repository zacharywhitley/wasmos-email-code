// Pre-compiled ResolvedBundle for the Phase 1 core components.
//
// In Phase 2+ this file will be replaced by build-time output from
// wasmos-styling-ir::compile against a .style source. For Phase 1 we
// hand-write the bundle in TS — the shape is small, the build
// infrastructure to invoke the Rust compiler from vite isn't wired up
// yet, and the paper compile already validated every value.
//
// The bundle mirrors exactly what compile.rs produces for a
// vela-button.style source spanning four variants (primary /
// secondary / quiet / destructive). Each variant is a distinct
// style block; the CSS backend emits one ::part(root) rule per
// variant.

import type { ResolvedBundle, ResolvedStyle } from "@wasmos/styling-css";

function buildVariant(
  variantValue: string,
  role: string,
  surfaceToken: string,
  surfaceHoverToken: string,
  contentToken: string,
): ResolvedStyle {
  return {
    component: "vela-button",
    part: "root",
    variant: ["variant", variantValue],
    role,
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
        axis: "surface",
        kind: {
          tag: "static-token",
          name: "spacing.inline.m",
          resolved: "16px",
        },
      },
      {
        axis: "surface",
        kind: {
          tag: "static-token",
          name: "spacing.block.m",
          resolved: "8px",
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
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.weight",
          resolved: "500",
        },
      },
      {
        axis: "content",
        kind: {
          tag: "static-token",
          name: "typography.body.m.line-height",
          resolved: "1.5",
        },
      },
    ],
    states: [
      {
        name: "default",
        properties: [
          {
            axis: "surface",
            kind: { tag: "token", name: surfaceToken, resolved: "" },
          },
          {
            axis: "content",
            kind: { tag: "token", name: contentToken, resolved: "" },
          },
          { axis: "border", kind: { tag: "literal", value: "none" } },
          {
            axis: "elevation",
            kind: {
              tag: "token",
              name: "elevation.raised",
              resolved: "",
            },
          },
        ],
      },
      {
        name: "hover",
        properties: [
          {
            axis: "surface",
            kind: { tag: "token", name: surfaceHoverToken, resolved: "" },
          },
        ],
      },
      {
        name: "focus-visible",
        properties: [
          {
            axis: "focus",
            kind: { tag: "role", id: "focus.strong", resolved: "" },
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
              resolved: "",
            },
          },
          { axis: "interaction", kind: { tag: "literal", value: "blocked" } },
        ],
      },
    ],
    extensions: [],
  };
}

/** The vela-button style bundle. */
export const velaButtonBundle: ResolvedBundle = {
  themeName: "light",
  themeTokens: {},
  styles: [
    buildVariant(
      "primary",
      "action.primary",
      "color.accent",
      "color.accent-hover",
      "color.on-accent",
    ),
    buildVariant(
      "secondary",
      "action.secondary",
      "color.secondary",
      "color.secondary-hover",
      "color.on-secondary",
    ),
    buildVariant(
      "quiet",
      "action.quiet",
      "color.quiet",
      "color.quiet-hover",
      "color.on-quiet",
    ),
    buildVariant(
      "destructive",
      "action.destructive",
      "color.destructive",
      "color.destructive-hover",
      "color.on-destructive",
    ),
  ],
};
