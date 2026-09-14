// Public surface for @wasmos/styling-css.
//
//   import { emit, tokenToVar } from "@wasmos/styling-css";
//   const { css } = emit(bundle, theme);
//   document.head.appendChild(Object.assign(document.createElement("style"), { textContent: css }));
//
// The consumer feeds a ResolvedBundle (produced by
// wasmos-styling-ir::compile — either at build time as a serialised
// JSON blob, or at runtime by round-tripping through a JS mirror)
// and a Theme (a plain token map). Output is deterministic per
// (bundle, theme).

export { emit, tokenToVar } from "./emit.js";
export type { EmittedCss } from "./emit.js";
export type {
  AxisName,
  ExtensionBlock,
  ExtensionDecl,
  PropertyKind,
  ResolvedBundle,
  ResolvedProperty,
  ResolvedState,
  ResolvedStyle,
  StateName,
  Theme,
} from "./types.js";
