// @vela/reactive — `compute`.
//
// "Fold these dependencies into a memoized reactive value." Returns
// a `ReadonlyCell<T>` — cheap `.get()`, `.subscribe(fn)` for change
// notifications, safely composable as a dep of another `derive` /
// `effect` / `compute`.
//
// Signature:
//
//   compute(deps, computeFn) -> ReadonlyCell<T>
//
// where:
//   deps      — array of selectors / Elements / reactive cells.
//   computeFn — pure `(values) => T`. Runs at most once per tick
//               regardless of how many upstream deps change; if the
//               new result is `Object.is`-equal to the previous
//               one, downstream `subscribe` listeners are NOT
//               notified (memoization at the value level).
//
// Cycle-detection guarantees the whole compute DAG converges: no
// `compute` can transitively depend on its own output.
//
// Design note: `compute` is deliberately lazy — the memoized value
// recomputes on `.get()` (or on `flush()` when a downstream node
// runs). This matches the "cost scales with the feature" constraint:
// a `compute` no one reads never runs, even if its deps churn.

import type { Cell, ReadonlyCell } from "./graph.js";
import { makeComputedCell } from "./graph.js";
import { resolveDeps, readDeps, depCells } from "./deps.js";
import type { Dep } from "./deps.js";

export function compute<T>(
  deps: ReadonlyArray<Dep>,
  computeFn: (values: Record<string, unknown>) => T,
): ReadonlyCell<T> {
  const resolved = resolveDeps(deps);
  const cells: ReadonlyArray<Cell<unknown>> = depCells(resolved);
  const label = `compute:${deps.length}deps`;

  const cell = makeComputedCell<T>(
    cells,
    () => computeFn(readDeps(resolved)),
    label,
  );
  return cell;
}
