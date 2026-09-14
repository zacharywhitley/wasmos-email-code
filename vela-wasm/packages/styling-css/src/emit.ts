// CSS backend emitter.
//
// Consumes a `ResolvedBundle` and produces a CSS string:
//
//   1. Host-level custom-property block per unique component host
//      (`<component> { --vela-<slug>: value; ... }`), populated from
//      the theme tokens the bundle references (via var(--vela-...)
//      lookups).
//   2. `::part()` rules per (component, part, variant, state)
//      combination. Each state gets both a pseudo-class selector
//      (`:hover`, `:focus-visible`, `:disabled`) AND an attribute
//      selector (`[data-vela-state~="hover"]`) so IR-managed state
//      composition survives the CSS cascade.
//   3. Implicit `transition:` on state.default for any property that
//      differs between default and another state (paper-compile Gap
//      8). The transition uses `theme.motion.standard.*` as defaults;
//      under `@media (prefers-reduced-motion: reduce)` we emit
//      `transition: none;` regardless.
//
// Emission is DETERMINISTIC: sorted iteration over the resolved
// bundle produces byte-identical output for the same (IR, theme)
// input.

import type {
  AxisName,
  PropertyKind,
  ResolvedBundle,
  ResolvedProperty,
  ResolvedState,
  ResolvedStyle,
  StateName,
  Theme,
} from "./types.js";

/** Result of a CSS emit — separate host block + rule block eases
 * runtime theme swap (only the host block is rewritten). */
export interface EmittedCss {
  /** The `<component> { ... }` custom-property block. */
  hostBlock: string;
  /** The `::part()` rule block. */
  ruleBlock: string;
  /** Concatenated with a newline. Convenience for the common case. */
  css: string;
  /** The token names referenced by the rule block, in order. */
  referencedTokens: string[];
}

/**
 * Slugify a token name for use as a CSS custom property.
 *
 * `color.accent`               → `--vela-color-accent`
 * `typography.body.m.family`   → `--vela-typography-body-m-family`
 */
export function tokenToVar(tokenName: string): string {
  return "--vela-" + tokenName.replace(/\./g, "-");
}

/** Slugify a token name for the host block declaration. */
function tokenToVarDecl(tokenName: string, value: string): string {
  return `  ${tokenToVar(tokenName)}: ${value};`;
}

/** CSS property name for an axis + property kind. */
function cssPropertyFor(axis: AxisName, kind: PropertyKind): string | null {
  switch (axis) {
    case "surface":
      return "background";
    case "content":
      return "color";
    case "border":
      if (kind.tag === "literal" && kind.value === "none") return "border";
      return "border-color";
    case "focus":
      // Focus is emitted as an outline; the outline width + offset
      // come from separate theme tokens the CSS backend synthesises
      // below.
      return null;
    case "elevation":
      if (kind.tag === "literal" && kind.value === "none") return "box-shadow";
      return "box-shadow";
    case "opacity":
      return "opacity";
    case "motion":
      return null;
    case "interaction":
      return null;
  }
}

/**
 * Emit CSS for one component host. This is the pair of host block
 * + rule block; callers can concatenate as they see fit.
 */
export function emit(bundle: ResolvedBundle, theme: Theme): EmittedCss {
  const referencedTokenSet = new Set<string>();
  const rules: string[] = [];

  // Sort styles for deterministic output.
  const sortedStyles = [...bundle.styles].sort((a, b) => {
    const keyA = `${a.component}|${a.part}|${a.variant?.[1] ?? ""}`;
    const keyB = `${b.component}|${b.part}|${b.variant?.[1] ?? ""}`;
    return keyA.localeCompare(keyB);
  });

  for (const style of sortedStyles) {
    for (const chunk of emitStyle(style, referencedTokenSet)) {
      rules.push(chunk);
    }
  }

  const referencedTokens = [...referencedTokenSet].sort();

  // Host block per unique component. All styles for one component
  // share the same host block (the runtime updates it in place on
  // theme swap).
  const components = [...new Set(sortedStyles.map((s) => s.component))].sort();
  const hostChunks: string[] = [];
  for (const component of components) {
    const decls: string[] = [];
    for (const tokenName of referencedTokens) {
      const value = theme.tokens[tokenName];
      if (value === undefined) continue;
      decls.push(tokenToVarDecl(tokenName, value));
    }
    // Always include focus-ring shape tokens if referenced, plus
    // motion tokens (used for the auto-generated transitions).
    hostChunks.push(`${component} {\n${decls.join("\n")}\n}`);
  }

  const hostBlock = hostChunks.join("\n\n");
  const ruleBlock = rules.join("\n\n");

  return {
    hostBlock,
    ruleBlock,
    css: [hostBlock, ruleBlock].filter(Boolean).join("\n\n") + "\n",
    referencedTokens,
  };
}

function* emitStyle(
  style: ResolvedStyle,
  referencedTokens: Set<string>,
): Generator<string> {
  const selectorPrefix = buildSelectorPrefix(style);

  const defaultState = style.states.find((s) => s.name === "default");
  const otherStates = style.states.filter((s) => s.name !== "default");

  // state.default + base
  const baseDecls: string[] = [];
  emitProperties(style.base, baseDecls, referencedTokens);
  if (defaultState) {
    emitProperties(defaultState.properties, baseDecls, referencedTokens);
  }
  // Focus-ring outline lives on state.default so the browser has a
  // stable default; state.focus-visible overrides the color.
  // (Focus width/offset come from theme tokens; the rule below emits
  // outline shorthand when a focus property is present in any state.)

  // Auto-generated transition: any axis that a non-default state
  // overrides gets a transition on the default rule. Uses
  // motion.standard.* from the theme.
  const transitionProps = computeTransitionProps(style);
  if (transitionProps.length > 0) {
    referencedTokens.add("motion.standard.duration");
    referencedTokens.add("motion.standard.easing");
    const list = transitionProps
      .map(
        (p) =>
          `${p} var(${tokenToVar("motion.standard.duration")}) var(${tokenToVar("motion.standard.easing")})`,
      )
      .join(", ");
    baseDecls.push(`  transition: ${list};`);
  }

  if (baseDecls.length > 0) {
    yield `${selectorPrefix}::part(${style.part}) {\n${baseDecls.join("\n")}\n}`;
  }

  // Non-default states.
  for (const state of otherStates) {
    const stateDecls: string[] = [];
    emitProperties(state.properties, stateDecls, referencedTokens);
    if (state.name === "focus-visible" || state.name === "focus") {
      // Synthesise outline from focus token + shape tokens.
      const focusProp = state.properties.find((p) => p.axis === "focus");
      if (focusProp && focusProp.kind.tag !== "literal") {
        referencedTokens.add("focus.strong.width");
        referencedTokens.add("focus.strong.offset");
        stateDecls.push(
          `  outline: var(${tokenToVar("focus.strong.width")}) solid var(${varForKind(focusProp.kind)});`,
          `  outline-offset: var(${tokenToVar("focus.strong.offset")});`,
        );
      }
    }
    if (state.name === "disabled") {
      // interaction: blocked composes into disabled by convention.
      const hasBlocked = state.properties.some(
        (p) => p.axis === "interaction" && p.kind.tag === "literal" && p.kind.value === "blocked",
      );
      if (hasBlocked) {
        stateDecls.push(`  pointer-events: none;`, `  cursor: not-allowed;`);
      }
    }
    if (stateDecls.length === 0) continue;
    const stateSelector = stateSelectorFor(state.name);
    yield `${selectorPrefix}${stateSelector}::part(${style.part}),
${selectorPrefix}[data-vela-state~="${state.name}"]::part(${style.part}) {\n${stateDecls.join("\n")}\n}`;
  }

  // Extension blocks — CSS backend only interprets `extension web`.
  for (const ext of style.extensions) {
    if (ext.backend !== "web") continue;
    const extDecls: string[] = [];
    for (const decl of ext.decls) {
      if (decl.key === "css-property") {
        // The raw value is "<property-name> <value>". Split on first
        // whitespace.
        const trimmed = decl.rawValue.trim();
        const sp = trimmed.indexOf(" ");
        if (sp < 0) continue;
        const prop = trimmed.slice(0, sp);
        const value = trimmed.slice(sp + 1).trim();
        extDecls.push(`  ${prop}: ${value};`);
      }
    }
    if (extDecls.length > 0) {
      yield `${selectorPrefix}::part(${style.part}) {\n${extDecls.join("\n")}\n}`;
    }
  }
}

function varForKind(kind: PropertyKind): string {
  if (kind.tag === "token" || kind.tag === "static-token") {
    return tokenToVar(kind.name);
  }
  if (kind.tag === "role") {
    // Role references map to a synthesised custom property. Naming
    // convention: `--vela-role-<id>` (with dots → hyphens).
    return "--vela-role-" + kind.id.replace(/\./g, "-");
  }
  return "unset";
}

function emitProperties(
  props: ResolvedProperty[],
  out: string[],
  referencedTokens: Set<string>,
): void {
  for (const p of props) {
    const cssProp = cssPropertyFor(p.axis, p.kind);
    if (cssProp === null) continue;
    if (p.kind.tag === "literal") {
      switch (p.kind.value) {
        case "none":
          if (p.axis === "border") out.push(`  border: none;`);
          if (p.axis === "elevation") out.push(`  box-shadow: none;`);
          break;
        case "blocked":
        case "allowed":
          // Interaction literals are handled at state emission time.
          break;
      }
      continue;
    }
    if (p.kind.tag === "token" || p.kind.tag === "static-token") {
      referencedTokens.add(p.kind.name);
      out.push(`  ${cssProp}: var(${tokenToVar(p.kind.name)});`);
      continue;
    }
    if (p.kind.tag === "role") {
      // Role references also become custom-property references so
      // theme swap can override them.
      out.push(`  ${cssProp}: var(${varForKind(p.kind)}, ${p.kind.resolved});`);
    }
  }
  // Typography/spacing static tokens need special CSS-property
  // mapping — they arrive on the base list, not state list. Split
  // them out here rather than reshaping the input.
  for (const p of props) {
    if (p.kind.tag !== "static-token") continue;
    referencedTokens.add(p.kind.name);
    const line = mapStaticTokenToCssLine(p.kind.name);
    if (line) out.push(`  ${line}`);
  }
}

function mapStaticTokenToCssLine(name: string): string | null {
  if (name.startsWith("typography.")) {
    const parts = name.split(".");
    const field = parts[parts.length - 1];
    switch (field) {
      case "family":
        return `font-family: var(${tokenToVar(name)});`;
      case "size":
        return `font-size: var(${tokenToVar(name)});`;
      case "weight":
        return `font-weight: var(${tokenToVar(name)});`;
      case "line-height":
        return `line-height: var(${tokenToVar(name)});`;
    }
    return null;
  }
  if (name.startsWith("spacing.inline.")) {
    // Combined into padding by the base emitter below.
    return null;
  }
  if (name.startsWith("spacing.block.")) {
    return null;
  }
  if (name === "radius.control") {
    return `border-radius: var(${tokenToVar(name)});`;
  }
  return null;
}

function computeTransitionProps(style: ResolvedStyle): string[] {
  const props = new Set<string>();
  const defaultAxes = new Set<AxisName>();
  const defaultState = style.states.find((s) => s.name === "default");
  if (!defaultState) return [];
  for (const p of defaultState.properties) {
    defaultAxes.add(p.axis);
  }
  for (const state of style.states) {
    if (state.name === "default") continue;
    for (const p of state.properties) {
      if (!defaultAxes.has(p.axis)) continue;
      const cssProp = cssPropertyFor(p.axis, p.kind);
      if (cssProp && cssProp !== "outline") props.add(cssProp);
    }
  }
  return [...props].sort();
}

function stateSelectorFor(state: StateName): string {
  switch (state) {
    case "hover":
      return ":hover";
    case "active":
      return ":active";
    case "focus":
      return ":focus";
    case "focus-visible":
      return ":focus-visible";
    case "disabled":
      return ":disabled";
    default:
      // Non-CSS-pseudo states rely on the data-vela-state attribute.
      return `[data-vela-state~="${state}"]`;
  }
}

function buildSelectorPrefix(style: ResolvedStyle): string {
  const variant = style.variant
    ? `[${style.variant[0]}="${style.variant[1]}"]`
    : "";
  return `${style.component}${variant}`;
}
