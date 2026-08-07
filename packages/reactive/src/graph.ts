// @vela/reactive — dependency graph substrate.
//
// One graph, three primitives (`derive`, `effect`, `compute`) all
// register nodes into it. Design constraints from D-014:
//
//   - No hidden global runtime beyond this graph. A page that never
//     imports a primitive never pays for one.
//   - Every registered node has an explicit dependency list. There
//     is NO auto-tracking via property-access proxies — the whole
//     premise of D-014 is that a developer states dependencies
//     explicitly ("HTML remains primary; reactivity describes
//     dependencies, not runtime").
//   - Cycles throw. Silently allowing them would hide bugs;
//     detecting them on registration means the failure mode is
//     synchronous at authoring time, not asynchronous at flush time.
//
// The graph itself has no notion of DOM. Nodes carry:
//   - `deps`      — the reactive cells they depend on.
//   - `read`      — pure function that pulls the current value out
//                   of each dep (identity for cells; DOM-reader for
//                   selector deps) and returns the aggregated map.
//   - `flush`     — the side-effectful application (write DOM, run
//                   effectFn, recompute a memoized cell).
//   - `dependents` — back-edges maintained during registration so a
//                   value change propagates only to interested nodes.

import { schedule } from "./scheduler.js";

/**
 * A reactive cell — the "value that can change and notify" primitive.
 * `compute()` returns one; DOM-selector dependencies are wrapped in
 * one internally so the graph sees a single dep shape.
 */
export interface ReadonlyCell<T> {
  /** Current value. Synchronous; cheap. */
  get(): T;
  /** Subscribe to changes. Returns an unsubscribe fn. */
  subscribe(listener: (value: T) => void): () => void;
}

/**
 * Mutable variant used internally. External callers get
 * `ReadonlyCell<T>` back from `compute()`; the mutable API is only
 * for the graph's own bookkeeping (and for the DOM-selector cell the
 * bootstrap wires into `input` events).
 *
 * @internal
 */
export interface Cell<T> extends ReadonlyCell<T> {
  set(value: T): void;
  /** Mark this cell dirty (for cells whose "value" is a memoized
   * computation — the cell doesn't hold the value directly, it
   * recomputes on `get()`). No listeners are notified until `flush`
   * actually applies changes. */
  markDirty(): void;
  /** Internal node handle so the graph can wire dep → dependent
   * edges when a downstream primitive registers. */
  readonly node: GraphNode;
}

/**
 * A registered graph node — the shared shape `derive` / `effect` /
 * `compute` all reduce to.
 *
 * @internal
 */
export interface GraphNode {
  /** Stable id; used for cycle detection error messages. */
  readonly id: number;
  /** Optional caller-friendly label. Surfaced in cycle errors. */
  readonly label: string;
  /** Cells this node reads. */
  readonly deps: ReadonlySet<Cell<unknown>>;
  /** Nodes that read this node's cell (populated when this node
   * owns a cell — `compute` does, `derive`/`effect` don't). */
  readonly dependents: Set<GraphNode>;
  /** Called by the scheduler; performs the write / side effect /
   * memoized recompute. */
  flush(): void;
  /** Dirty bit; scheduled runs check-and-clear this. */
  dirty: boolean;
  /** Dispose — remove this node from the graph, drop dep → dependent
   * back-edges, and cancel any pending flush. */
  dispose(): void;
}

let nextId = 0;

/**
 * Create a cell holding a static value. Setting it schedules a
 * flush for every dependent registered against it.
 *
 * @internal
 */
export function makeValueCell<T>(initial: T, label: string): Cell<T> {
  let value = initial;
  const listeners = new Set<(v: T) => void>();
  const node: GraphNode = {
    id: nextId++,
    label,
    deps: new Set(),
    dependents: new Set(),
    dirty: false,
    flush(): void {
      // Value cells don't recompute — they're the source. `set`
      // notifies listeners directly; the flush is a no-op except
      // for clearing the dirty bit.
      node.dirty = false;
    },
    dispose(): void {
      listeners.clear();
      node.dependents.clear();
    },
  };
  const cell: Cell<T> = {
    node,
    get(): T {
      return value;
    },
    set(next: T): void {
      if (Object.is(next, value)) return;
      value = next;
      for (const l of listeners) l(next);
      propagate(node);
    },
    markDirty(): void {
      // Value cells are never dirty in the "needs recompute" sense.
      propagate(node);
    },
    subscribe(listener: (v: T) => void): () => void {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
  return cell;
}

/**
 * Create a cell whose value is a memoized computation over `deps`.
 * The cell recomputes lazily on `get()` when its dirty bit is set.
 * Used by `compute()`; also usable directly from `derive`/`effect`
 * to fold repeated dep reads into a single memo.
 *
 * @internal
 */
export function makeComputedCell<T>(
  deps: ReadonlyArray<Cell<unknown>>,
  computeFn: () => T,
  label: string,
): Cell<T> {
  let cached: T;
  let hasValue = false;
  const listeners = new Set<(v: T) => void>();

  // The `node.dirty` bit is the single source of truth: it means both
  // "needs to re-run its flush" (from the scheduler's perspective)
  // and "the cached value is stale" (from `.get()`'s perspective).
  // Unifying them prevents a class of bugs where an upstream
  // propagate() marks `node.dirty` for scheduling but the closure's
  // separate flag stays false, so `.get()` returns stale data.
  const node: GraphNode = {
    id: nextId++,
    label,
    deps: new Set(deps),
    dependents: new Set(),
    dirty: true,
    flush(): void {
      if (!node.dirty && hasValue) return;
      const next = computeFn();
      node.dirty = false;
      if (hasValue && Object.is(next, cached)) return;
      cached = next;
      hasValue = true;
      for (const l of listeners) l(next);
    },
    dispose(): void {
      for (const d of node.deps) d.node.dependents.delete(node);
      node.dependents.clear();
      listeners.clear();
    },
  };
  // Wire the back-edges so propagate() from any upstream cell reaches us.
  for (const d of deps) d.node.dependents.add(node);
  checkForCycle(node);

  const cell: Cell<T> = {
    node,
    get(): T {
      // Lazy recompute — even if a downstream flush hasn't run yet
      // (e.g. a caller reads inside its own tick), `.get()` returns
      // the current value derived from the current dep values.
      if (node.dirty || !hasValue) {
        cached = computeFn();
        hasValue = true;
        node.dirty = false;
      }
      return cached;
    },
    set(): void {
      throw new Error(
        `@vela/reactive: computed cell '${label}' is read-only`,
      );
    },
    markDirty(): void {
      if (node.dirty) return;
      node.dirty = true;
      propagate(node);
    },
    subscribe(listener: (v: T) => void): () => void {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
  return cell;
}

/**
 * Register a leaf side-effect node — `derive` and `effect` both
 * reduce to this. The node reads its deps and calls `apply`; there
 * is no cell to memoize.
 *
 * @internal
 */
export function registerSink(
  deps: ReadonlyArray<Cell<unknown>>,
  apply: () => void,
  label: string,
): GraphNode {
  const node: GraphNode = {
    id: nextId++,
    label,
    deps: new Set(deps),
    dependents: new Set(),
    dirty: true,
    flush(): void {
      if (!node.dirty) return;
      node.dirty = false;
      apply();
    },
    dispose(): void {
      for (const d of node.deps) d.node.dependents.delete(node);
      node.dependents.clear();
    },
  };
  for (const d of deps) d.node.dependents.add(node);
  checkForCycle(node);
  // Kick a flush so the sink runs once with the initial dep values.
  schedule(node);
  return node;
}

/**
 * Walk the dependency graph from `changed` outward, marking every
 * dependent dirty and scheduling it for the next flush. Compute
 * cells that recompute here also propagate further so a `derive`
 * downstream of a `compute` downstream of a value cell picks up
 * changes.
 *
 * Uses a local `seen` set as the "already visited this walk" guard.
 * `node.dirty` is NOT reused for that purpose because a lazily-
 * initialized compute is created with `dirty = true` — reusing
 * `dirty` here would silently drop the first propagation into it.
 * The scheduler's Set-backed queue makes `schedule()` idempotent
 * regardless, so re-scheduling is harmless.
 *
 * @internal
 */
function propagate(changed: GraphNode): void {
  const queue: GraphNode[] = [];
  const seen = new Set<GraphNode>();
  for (const d of changed.dependents) queue.push(d);
  while (queue.length > 0) {
    const n = queue.shift()!;
    if (seen.has(n)) continue;
    seen.add(n);
    n.dirty = true;
    schedule(n);
    for (const d of n.dependents) queue.push(d);
  }
}

/**
 * DFS from `node` through its `deps`' transitive `deps` — if the
 * chain ever loops (visits the same node twice on one path) OR
 * reaches `node` itself, there is a cycle. Called during
 * registration so the throw is synchronous at authoring time, per
 * D-014's "authoring surface should not hide runtime failures."
 *
 * Two conditions trigger a throw:
 *
 *   (a) A transitive dep IS `node` — the caller managed to hand us
 *       a chain that reaches the node we're currently registering.
 *       Not possible through the ordinary public API (the new
 *       node's identity doesn't exist yet), but can happen with
 *       hand-built graphs or a future extension that lets a cell's
 *       deps be mutated post-registration.
 *   (b) Any existing cell in the transitive dep chain has a
 *       self-referential dep loop (`A → B → A`). Detected by
 *       tracking the current DFS path and throwing if a node
 *       appears twice on it.
 *
 * Complexity: O(|nodes reachable from node.deps|) per registration.
 * Fine for the target audience of "one derived total per form"; a
 * page with thousands of primitives is out of scope for D-014
 * (that's the full-component tier, D-002).
 */
function checkForCycle(node: GraphNode): void {
  const path = new Set<GraphNode>();
  const visit = (n: GraphNode): void => {
    if (n === node) {
      throw new Error(
        `@vela/reactive: cycle detected registering '${node.label}' — its dependency chain loops back to itself`,
      );
    }
    if (path.has(n)) {
      throw new Error(
        `@vela/reactive: cycle detected — '${n.label}' participates in a dependency loop reachable from '${node.label}'`,
      );
    }
    path.add(n);
    for (const d of n.deps) visit(d.node);
    path.delete(n);
  };
  for (const d of node.deps) visit(d.node);
}
