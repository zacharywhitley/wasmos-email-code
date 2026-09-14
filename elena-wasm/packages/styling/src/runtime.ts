// Runtime for the Vela Styling IR.
//
// See index.ts for the public surface commentary.

import type { EmittedCss, ResolvedBundle, Theme } from "@wasmos/styling-css";
import { emit as emitCss } from "@wasmos/styling-css";

/**
 * A backend takes a resolved bundle + a theme and returns an emit
 * result. Alternative backends (SSR, terminal, native) register via
 * `setBackend()`. Phase 1 ships one backend (CSS + Shadow DOM);
 * every other backend is a Phase 2+ deliverable per the design doc.
 */
export interface Backend {
  name: string;
  emit(bundle: ResolvedBundle, theme: Theme): EmittedCss;
}

const CSS_BACKEND: Backend = {
  name: "css",
  emit: emitCss,
};

/** Runtime state, kept module-local so a page has one styling stack.
 */
interface State {
  backend: Backend;
  themes: Map<string, Theme>;
  bundles: Map<string, ResolvedBundle>;
  /** Per-bundle: the host <style> element that carries the theme's
   * custom-property block. Swapped in place on setTheme. */
  hostElements: Map<string, HTMLStyleElement>;
  /** Per-bundle: the <style> element that carries the ::part() rule
   * block. Emitted once; never rewritten by setTheme. */
  ruleElements: Map<string, HTMLStyleElement>;
  currentTheme: string | null;
  targetDocument: Document | null;
}

function initialState(): State {
  return {
    backend: CSS_BACKEND,
    themes: new Map(),
    bundles: new Map(),
    hostElements: new Map(),
    ruleElements: new Map(),
    currentTheme: null,
    targetDocument: null,
  };
}

let state: State = initialState();

export interface StylingRuntimeOptions {
  /** Which document to inject <style> elements into. Defaults to
   * `globalThis.document` if present. */
  document?: Document;
}

function getDoc(opts?: StylingRuntimeOptions): Document {
  const doc = opts?.document ?? state.targetDocument ?? (globalThis as { document?: Document }).document;
  if (!doc) {
    throw new Error(
      "@wasmos/styling: no document available (pass options.document, call setBackend, or run in a browser)",
    );
  }
  state.targetDocument = doc;
  return doc;
}

/** Register a bundle by name. Calling this does NOT emit CSS — call
 * `applyBundle(name)` after registering, or `setTheme(...)` (which
 * re-applies every registered bundle). */
export function registerBundle(name: string, bundle: ResolvedBundle): void {
  state.bundles.set(name, bundle);
}

/** Register a theme by name. The runtime picks a theme via
 * `setTheme(name)`; if no theme is active when a bundle is applied,
 * the bundle's own `themeName` is used as the initial theme name. */
export function registerTheme(theme: Theme): void {
  state.themes.set(theme.name, theme);
  if (state.currentTheme === null) {
    state.currentTheme = theme.name;
  }
}

/** Swap the runtime backend. */
export function setBackend(backend: Backend): void {
  state.backend = backend;
}

/** Return the currently applied theme name, or null. */
export function getCurrentTheme(): string | null {
  return state.currentTheme;
}

/**
 * Emit CSS for the given bundle using the current theme and inject
 * it into the document.
 *
 * Two <style> elements per bundle are created and kept for the life
 * of the page:
 *   - `data-vela-bundle="<name>-host"` — the custom-property block.
 *     Rewritten by `setTheme(...)`.
 *   - `data-vela-bundle="<name>-rules"` — the ::part() rule block.
 *     Written once; never rewritten.
 *
 * Splitting host and rule blocks into two elements is what makes
 * the theme swap cheap (only one element's textContent changes;
 * every ::part() rule re-cascades via var() lookup).
 */
export function applyBundle(name: string, opts?: StylingRuntimeOptions): void {
  const bundle = state.bundles.get(name);
  if (!bundle) {
    throw new Error(`@wasmos/styling: bundle '${name}' not registered`);
  }
  const themeName = state.currentTheme ?? bundle.themeName;
  const theme = state.themes.get(themeName);
  if (!theme) {
    throw new Error(
      `@wasmos/styling: theme '${themeName}' is not registered (bundle=${name})`,
    );
  }
  const doc = getDoc(opts);
  const result = state.backend.emit(bundle, theme);

  const hostEl = ensureStyleElement(doc, `${name}-host`);
  hostEl.textContent = result.hostBlock;
  state.hostElements.set(name, hostEl);

  const ruleEl = ensureStyleElement(doc, `${name}-rules`);
  ruleEl.textContent = result.ruleBlock;
  state.ruleElements.set(name, ruleEl);
}

/**
 * Swap the active theme by name.
 *
 * Every registered bundle's host block is re-emitted against the new
 * theme; rule blocks are NOT touched. Existing DOM nodes stay in
 * place — the browser re-cascades ::part() rules automatically as
 * the referenced custom properties change on the host element.
 *
 * If the requested theme isn't registered, the current theme stays
 * in place and this function returns false. On success returns true.
 */
export function setTheme(themeName: string, opts?: StylingRuntimeOptions): boolean {
  const theme = state.themes.get(themeName);
  if (!theme) return false;
  const doc = getDoc(opts);
  state.currentTheme = themeName;
  for (const [name, bundle] of state.bundles) {
    const result = state.backend.emit(bundle, theme);
    const hostEl = ensureStyleElement(doc, `${name}-host`);
    hostEl.textContent = result.hostBlock;
    state.hostElements.set(name, hostEl);
    // Rule element only created if not already present.
    if (!state.ruleElements.has(name)) {
      const ruleEl = ensureStyleElement(doc, `${name}-rules`);
      ruleEl.textContent = result.ruleBlock;
      state.ruleElements.set(name, ruleEl);
    }
  }
  return true;
}

/** Reset all runtime state — TEST HELPER ONLY. */
export function __resetForTests(): void {
  state = initialState();
}

/** Remove every injected style element and reset the runtime. */
export function clearAll(opts?: StylingRuntimeOptions): void {
  const doc = opts?.document ?? state.targetDocument;
  if (doc) {
    for (const el of state.hostElements.values()) el.remove();
    for (const el of state.ruleElements.values()) el.remove();
  }
  __resetForTests();
}

function ensureStyleElement(doc: Document, key: string): HTMLStyleElement {
  const existing = doc.querySelector(
    `style[data-vela-bundle="${key}"]`,
  ) as HTMLStyleElement | null;
  if (existing) return existing;
  const el = doc.createElement("style");
  el.setAttribute("data-vela-bundle", key);
  doc.head.appendChild(el);
  return el;
}
