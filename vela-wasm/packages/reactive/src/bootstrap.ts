// @vela/reactive — declarative bootstrap.
//
// A page can opt in to progressive reactivity with ONE script tag
// and one attribute:
//
//   <script src="/vela-reactive.js" data-derive="#total from #qty,#price"></script>
//
// The DSL is deliberately narrow — the JS API is primary; the
// attribute is a shorthand for the common case where the derived
// value is a straight named-function call on the collected deps.
//
// Grammar (single line, whitespace-flexible):
//
//   data-derive := TARGET "from" DEP ("," DEP)* ("as" FN)?
//   TARGET      := CSS selector
//   DEP         := CSS selector
//   FN          := identifier of a function on `window.vela.derivers`
//
// If `as FN` is omitted, the default deriver joins the collected
// values with a single space — enough to demonstrate the wiring is
// live ("type into #qty and watch #echo update") without pretending
// a declarative attribute can express arbitrary math. Real
// computations use the JS API.
//
// Symmetric shorthands:
//
//   data-effect="#status from #qty,#price as logChange"
//     → `effect(["#qty","#price"], window.vela.effects.logChange)`
//   data-compute="counterSquared from #counter as square"
//     → registers `compute(["#counter"], window.vela.computers.square)`
//       under `window.vela.cells.counterSquared` so a later
//       data-derive can name it.
//
// This module itself has NO top-level side effect — exports are
// tree-shakable. The auto-boot side effect lives in
// `./auto-boot.ts` which is what the `sideEffects: ["./dist/auto-boot.js"]`
// entry in package.json protects.

import { derive } from "./derive.js";
import { effect } from "./effect.js";
import { compute } from "./compute.js";
import type { ReadonlyCell } from "./graph.js";
import { flushSync } from "./scheduler.js";
import type { Dep } from "./deps.js";
import { computeSelector } from "./computed-selector.js";
import type { ComputedSelector } from "./computed-selector.js";

interface VelaGlobal {
  derivers: Record<string, (values: Record<string, unknown>) => unknown>;
  effects: Record<string, (values: Record<string, unknown>) => void>;
  computers: Record<string, (values: Record<string, unknown>) => unknown>;
  cells: Record<string, ReadonlyCell<unknown>>;
  derive: typeof derive;
  effect: typeof effect;
  compute: typeof compute;
}

declare global {
  interface Window {
    vela?: VelaGlobal;
  }
}

/**
 * Ensure `window.vela` exists and carries the primitives + the
 * registries the DSL looks up.
 */
export function installGlobal(): VelaGlobal {
  const w = globalThis as unknown as { vela?: VelaGlobal };
  if (w.vela) return w.vela;
  w.vela = {
    derivers: {
      __default: (values) => Object.values(values).join(" "),
    },
    effects: {},
    computers: {},
    cells: {},
    derive,
    effect,
    compute,
  };
  return w.vela;
}

/**
 * Scan the document for `<script data-derive>` / `data-effect` /
 * `data-compute` attributes and wire the corresponding primitives.
 * Called by `installReactiveOnBoot()`; also exported for tests /
 * shadow DOM callers that need to re-scan a subtree.
 */
export function scanDeclarative(root: ParentNode = document): void {
  const g = installGlobal();
  const nodes = root.querySelectorAll(
    "[data-derive],[data-effect],[data-compute]",
  );
  // Two-pass: `data-compute` first so `computed(NAME)` deps referenced
  // by later `data-derive` / `data-effect` attributes have their
  // producing cell already registered on `window.vela.cells`. Without
  // this a page authored top-to-bottom (compute below derive) would
  // fail to resolve the cell lookup. Introduced 2026-08-08 as part of
  // D-014 Phase-2 to make computed selectors work regardless of
  // authoring order.
  const passes: Array<[string, (attr: string, g: VelaGlobal) => void]> = [
    ["compute", wireCompute],
    ["derive", wireDerive],
    ["effect", wireEffect],
  ];
  for (const [kind, wire] of passes) {
    for (const node of Array.from(nodes)) {
      const el = node as HTMLElement;
      const attr = el.dataset[kind];
      if (attr) wire(attr, g);
    }
  }
}

interface Parsed {
  target: string;
  deps: string[];
  fn: string | undefined;
}

/**
 * Grammar: `TARGET from DEP,DEP,... [as FN]`. Whitespace is
 * flexible; `as` is case-insensitive; commas separate deps.
 *
 * Exported so tests can pin the accepted forms and reject malformed
 * ones without having to spin up the whole scanner.
 *
 * @internal
 */
export function parseDsl(input: string): Parsed {
  const s = input.trim();
  // Match: TARGET  FROM  DEPLIST  (AS FN)?
  const m = /^(\S.*?)\s+from\s+(\S.*?)(?:\s+as\s+(\S+))?\s*$/i.exec(s);
  if (!m) {
    throw new Error(
      `@vela/reactive: cannot parse '${input}' — expected 'TARGET from DEP1,DEP2,... [as FN]'`,
    );
  }
  const target = m[1]!.trim();
  const depsRaw = m[2]!.trim();
  const fn = m[3];
  const deps = depsRaw.split(",").map((d) => d.trim()).filter((d) => d.length > 0);
  if (deps.length === 0) {
    throw new Error(
      `@vela/reactive: '${input}' has an empty dependency list`,
    );
  }
  return { target, deps, fn };
}

/**
 * Resolve DSL dep strings to `Dep`-shaped runtime values. The default
 * case (any plain string that isn't a recognized function-form) is
 * treated as a CSS selector and passed through — `derive`/`effect`/
 * `compute` handle the selector-to-cell adaptation.
 *
 * Recognized function-forms:
 *
 *   computed(NAME)  — looks up `window.vela.cells[NAME]` (must be a
 *                     `ReadonlyCell<string>` holding a selector) and
 *                     wraps it with `computeSelector` so the graph
 *                     dep re-targets when the selector cell changes.
 *                     Introduced 2026-08-08 as part of D-014 Phase-2.
 *
 * @internal
 */
export function resolveDslDep(raw: string, g: VelaGlobal): Dep | ComputedSelector {
  const m = /^computed\(\s*([A-Za-z_$][\w$]*)\s*\)$/.exec(raw);
  if (m) {
    const cellName = m[1]!;
    const cell = g.cells[cellName];
    if (!cell) {
      throw new Error(
        `@vela/reactive: computed(${cellName}) — no cell registered under 'window.vela.cells.${cellName}'`,
      );
    }
    return computeSelector(cell as ReadonlyCell<string>);
  }
  // Plain selector string.
  return raw;
}

function resolveDslDeps(rawDeps: ReadonlyArray<string>, g: VelaGlobal): Dep[] {
  return rawDeps.map((r) => resolveDslDep(r, g) as Dep);
}

function wireDerive(attr: string, g: VelaGlobal): void {
  const { target, deps, fn } = parseDsl(attr);
  const registryFn = fn
    ? g.derivers[fn]
    : g.derivers["__default"];
  if (!registryFn) {
    throw new Error(
      `@vela/reactive: derive function '${fn}' not found on window.vela.derivers`,
    );
  }
  derive(target, resolveDslDeps(deps, g), registryFn);
}

function wireEffect(attr: string, g: VelaGlobal): void {
  const { deps, fn } = parseDsl(attr);
  if (!fn) {
    throw new Error(
      `@vela/reactive: data-effect requires 'as FN' — attribute '${attr}' has no effect function`,
    );
  }
  const registryFn = g.effects[fn];
  if (!registryFn) {
    throw new Error(
      `@vela/reactive: effect function '${fn}' not found on window.vela.effects`,
    );
  }
  effect(resolveDslDeps(deps, g), registryFn);
}

function wireCompute(attr: string, g: VelaGlobal): void {
  const { target, deps, fn } = parseDsl(attr);
  // The `target` here is a cell-registry name (identifier) rather
  // than a selector — `compute` produces a value, not a DOM write.
  if (!fn) {
    throw new Error(
      `@vela/reactive: data-compute requires 'as FN' — '${attr}' has no compute function`,
    );
  }
  const registryFn = g.computers[fn];
  if (!registryFn) {
    throw new Error(
      `@vela/reactive: compute function '${fn}' not found on window.vela.computers`,
    );
  }
  const cell = compute(resolveDslDeps(deps, g), registryFn);
  g.cells[target] = cell;
}

/**
 * The full boot sequence — install the global, scan the document,
 * force one synchronous flush so first paint already reflects the
 * declarative wiring. Called from `./auto-boot.ts` at module
 * top-level for pages that import that subpath, and callable
 * directly from JS for pages that want to control when the scan
 * happens (SPA route swaps, deferred loading, tests).
 *
 * A NON-browser environment (SSR, tests without a DOM) short-circuits.
 */
export function installReactiveOnBoot(): void {
  if (typeof document === "undefined") return;
  installGlobal();
  if (document.readyState === "loading") {
    document.addEventListener(
      "DOMContentLoaded",
      () => {
        scanDeclarative();
        flushSync();
      },
      { once: true },
    );
  } else {
    scanDeclarative();
    flushSync();
  }
}
