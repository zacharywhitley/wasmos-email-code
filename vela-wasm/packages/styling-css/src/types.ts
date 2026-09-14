// TypeScript mirror of `wasmos-styling-ir::ResolvedBundle`.
//
// The Rust compiler is the source of truth for what a compiled
// bundle looks like; this file re-states its shape so JS consumers
// (theme runtime, backend emitters, tests) can operate on it without
// spinning wasm. A bundle emitted from Rust deserializes 1:1 into
// this type.
//
// Keep the two representations in sync; any additive field lands in
// both.

export type AxisName =
  | "surface"
  | "content"
  | "border"
  | "focus"
  | "elevation"
  | "opacity"
  | "motion"
  | "interaction";

export type StateName =
  | "default"
  | "hover"
  | "active"
  | "focus"
  | "focus-visible"
  | "disabled"
  | "selected"
  | "invalid"
  | "loading"
  | "dragging";

export type PropertyKind =
  | { tag: "token"; name: string; resolved: string }
  | { tag: "role"; id: string; resolved: string }
  | { tag: "literal"; value: string }
  | { tag: "static-token"; name: string; resolved: string };

export interface ResolvedProperty {
  axis: AxisName;
  kind: PropertyKind;
}

export interface ResolvedState {
  name: StateName;
  properties: ResolvedProperty[];
}

export interface ExtensionDecl {
  key: string;
  rawValue: string;
}

export interface ExtensionBlock {
  backend: string;
  decls: ExtensionDecl[];
}

export interface ResolvedStyle {
  component: string;
  part: string;
  variant: [string, string] | null;
  role: string | null;
  /** Static (non-state) properties applied to every state. */
  base: ResolvedProperty[];
  states: ResolvedState[];
  extensions: ExtensionBlock[];
}

export interface ResolvedBundle {
  themeName: string;
  themeTokens: Record<string, string>;
  styles: ResolvedStyle[];
}

export interface Theme {
  name: string;
  tokens: Record<string, string>;
}
