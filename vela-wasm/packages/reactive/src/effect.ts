// @vela/reactive — `effect`.
//
// "When these dependencies change, run this side effect." Unlike
// `derive`, `effect` returns nothing — the callback owns whatever
// mutation it performs (DOM writes, `fetch`, `localStorage`, etc.).
//
// Signature:
//
//   effect(deps, effectFn) -> Disposable
//
// where:
//   deps     — array of selectors / Elements / reactive cells.
//   effectFn — takes the {key: value} map and does anything. Its
//              return value is IGNORED (any cleanup logic should
//              close over external state; there's no built-in
//              `onCleanup` hook — that's a Phase-2 escalation if
//              consumers actually need it).
//
// Batching semantics match `derive`: many dep changes in one tick
// coalesce into one effectFn call. **Idempotence is the caller's
// responsibility** — the same deps → the same effect result should
// be safe to re-run because the graph WILL re-run on any dep flip.
//
// Design note: `derive` and `effect` differ only in what happens
// after the callback returns. Rather than fold them into a single
// primitive with a "write result to target if present" flag, they
// stay separate for API clarity — a call site reads
// `effect(deps, () => …)` and knows immediately there's no target;
// no scanning for a possibly-absent third arg. Both reduce to
// `registerSink` internally so the runtime cost is identical.

import type { GraphNode } from "./graph.js";
import { registerSink } from "./graph.js";
import { resolveDeps, readDeps, depCells } from "./deps.js";
import type { Dep } from "./deps.js";
import type { Disposable } from "./derive.js";

export type { Disposable } from "./derive.js";

export function effect(
  deps: ReadonlyArray<Dep>,
  effectFn: (values: Record<string, unknown>) => void,
): Disposable {
  const resolved = resolveDeps(deps);
  const cells = depCells(resolved);
  const label = `effect:${deps.length}deps`;

  const apply = (): void => {
    const values = readDeps(resolved);
    effectFn(values);
  };

  const node: GraphNode = registerSink(cells, apply, label);
  return {
    dispose(): void {
      node.dispose();
    },
  };
}
