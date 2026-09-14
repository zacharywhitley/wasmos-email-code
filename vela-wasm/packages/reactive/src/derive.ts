// @vela/reactive — `derive`.
//
// "When these dependencies change, write this derived value to that
// selector." One line of Vela per D-014's central case.
//
// Signature:
//
//   derive(target, deps, deriveFn) -> Disposable
//
// where:
//   target   — a CSS selector, an Element, or a NodeList. When a
//              NodeList / multi-match, `deriveFn`'s result is
//              written to EVERY matched node.
//   deps     — array of selectors / Elements / reactive cells.
//   deriveFn — pure function of `{key: value}` → the derived value.
//              Runs on the next flush (rAF-batched); the write is
//              atomic per tick.
//
// The returned Disposable lets a caller un-wire (e.g. an SPA route
// swap tearing down its progressive-reactivity binding).

import type { Cell, GraphNode } from "./graph.js";
import { registerSink } from "./graph.js";
import { writeValue } from "./dom-cell.js";
import { resolveDeps, readDeps, depCells } from "./deps.js";
import type { Dep } from "./deps.js";

export type Target = string | Element | NodeListOf<Element> | ReadonlyArray<Element>;

export interface Disposable {
  dispose(): void;
}

/**
 * The workhorse primitive.
 *
 * Semantics per D-014:
 *   - Reactive boundaries are explicit — a `derive` names both its
 *     input selectors and its output selector; the surrounding
 *     document stays ordinary HTML.
 *   - Cost scales with the feature — one `derive` = one graph node
 *     + its dep listeners; no component tree, no scheduler tier.
 *   - HTML remains primary — the deriveFn returns a plain value;
 *     Vela decides where to write it based on the target element's
 *     shape (`.value` for form controls, `.textContent` otherwise).
 */
export function derive(
  target: Target,
  deps: ReadonlyArray<Dep>,
  deriveFn: (values: Record<string, unknown>) => unknown,
): Disposable {
  const targets = resolveTargets(target);
  const resolved = resolveDeps(deps);
  const cells: ReadonlyArray<Cell<unknown>> = depCells(resolved);
  const label = `derive→${targetLabel(targets)}`;

  const apply = (): void => {
    const values = readDeps(resolved);
    const next = deriveFn(values);
    for (const t of targets) writeValue(t, next);
  };

  const node: GraphNode = registerSink(cells, apply, label);
  return {
    dispose(): void {
      node.dispose();
    },
  };
}

function resolveTargets(target: Target): ReadonlyArray<Element> {
  if (typeof target === "string") {
    const list = document.querySelectorAll(target);
    if (list.length === 0) {
      throw new Error(
        `@vela/reactive: derive target selector '${target}' matched no element`,
      );
    }
    return Array.from(list);
  }
  if (target instanceof Element) return [target];
  // NodeList or readonly array of Element.
  return Array.from(target);
}

function targetLabel(targets: ReadonlyArray<Element>): string {
  if (targets.length === 0) return "(none)";
  const first = targets[0]!;
  const label = first.id ? `#${first.id}` : first.tagName.toLowerCase();
  return targets.length > 1 ? `${label}+${targets.length - 1}` : label;
}
