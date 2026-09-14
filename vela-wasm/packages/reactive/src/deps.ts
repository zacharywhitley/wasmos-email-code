// @vela/reactive — dependency-list resolution.
//
// `derive` / `effect` / `compute` all take an array of dependencies,
// where each entry can be either:
//
//   1. A DOM selector string (e.g. `"#qty"`, `"input[name=price]"`),
//   2. An Element already resolved by the caller (framework refs),
//   3. A ReadonlyCell<T> returned from a previous `compute()` call,
//      or a raw `Cell<T>` (internal — same shape either way).
//
// This module normalizes those three forms onto ONE internal
// `Cell<unknown>` shape the graph substrate consumes, plus a
// per-dep reader (`nameOf`) so `derive`'s callback receives a
// `{selectorOrIndex: value}` map rather than a positional tuple.

import type { Cell, ReadonlyCell } from "./graph.js";
import { selectorToCell, elementToCell } from "./dom-cell.js";
import { isComputedSelector } from "./computed-selector.js";
import type { ComputedSelector } from "./computed-selector.js";

/**
 * The public dependency shape. A selector string, a resolved
 * Element, a reactive cell, or a `ComputedSelector` — the last is a
 * live-retargeting wrapper produced by `computeSelector(...)` (D-014
 * Phase-2). Duck-typed cells (anything with a `.node` on it) are
 * treated as pre-registered internal cells.
 */
export type Dep = string | Element | ReadonlyCell<unknown> | ComputedSelector;

export interface ResolvedDep {
  /** The cell to subscribe to. */
  cell: Cell<unknown>;
  /** The key this dep is exposed as in the `deriveFn`'s input map. */
  key: string;
}

/**
 * Turn a public dep list into the internal (cell + label) form the
 * graph substrate consumes. Called once per `derive`/`effect`/`compute`.
 */
export function resolveDeps(deps: ReadonlyArray<Dep>): ReadonlyArray<ResolvedDep> {
  return deps.map((dep, i) => resolveOne(dep, i));
}

function resolveOne(dep: Dep, index: number): ResolvedDep {
  if (typeof dep === "string") {
    return { cell: selectorToCell(dep), key: dep };
  }
  if (dep instanceof Element) {
    return {
      cell: elementToCell(dep),
      key: dep.id ? `#${dep.id}` : `element:${index}`,
    };
  }
  if (isComputedSelector(dep)) {
    // Live-retargeting selector. `dep.cell` is a plain Cell<string>
    // the ComputedSelector keeps in sync with whichever element its
    // source selector currently matches — the graph treats it as an
    // ordinary cell so no per-dep-type branching downstream.
    return {
      cell: dep.cell as unknown as Cell<unknown>,
      key: dep.cell.node.label,
    };
  }
  // Reactive cell — must carry the internal `node` handle. External
  // callers only see `ReadonlyCell<T>` in TypeScript, but the
  // actual object also has `node` + `set` + `markDirty` we need.
  const cell = dep as Cell<unknown>;
  if (!cell.node) {
    throw new Error(
      `@vela/reactive: dep #${index} is not a selector, Element, or reactive cell`,
    );
  }
  return { cell, key: cell.node.label };
}

/**
 * Build the `{key: value}` map `derive`/`effect`/`compute`
 * callbacks receive. Reading through `.get()` is cheap for value
 * cells and drives a re-flush of a compute cell if it's dirty.
 */
export function readDeps(
  resolved: ReadonlyArray<ResolvedDep>,
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const { cell, key } of resolved) {
    out[key] = cell.get();
  }
  return out;
}

/**
 * The just-cells view — used by the graph substrate to wire back-edges.
 */
export function depCells(resolved: ReadonlyArray<ResolvedDep>): ReadonlyArray<Cell<unknown>> {
  return resolved.map((r) => r.cell);
}
