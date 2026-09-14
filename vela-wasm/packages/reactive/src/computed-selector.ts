// @vela/reactive — computed selectors.
//
// D-014 Phase-2 extension: a selector that is itself reactive. When
// the CSS selector STRING changes (because the cell that produces it
// updated), the dep re-targets — subscribes to a different element,
// unhooks from the old one, and pushes the new element's current
// value through the graph.
//
// JS API:
//
//   const selectorCell = compute(["#sectionSelector"],
//     ({ "#sectionSelector": s }) => `[data-section="${s}"] .title`);
//   const liveDep = computeSelector(selectorCell);
//   derive("#activeTitle", [liveDep], (values) => Object.values(values)[0]);
//
// DSL:
//
//   <div data-compute="currentSection from #sectionSelector as sectionSel"></div>
//   <output id="activeTitle" data-derive="#activeTitle from computed(currentSection) as passthrough"></output>
//
// The `computed(NAME)` entry in the DSL dep list looks up
// `window.vela.cells[NAME]` and wraps it with `computeSelector`.
//
// Design decisions:
//
//   - `computeSelector(source)` takes a `ReadonlyCell<string>`. The
//     brief's original signature (`fn: () => string`) implied a plain
//     closure, but D-014 constraint 2 forbids implicit auto-tracking;
//     the closure would need explicit deps to actually be reactive.
//     Handing in a `ReadonlyCell<string>` (produced via `compute([…], fn)`
//     or a plain value cell) keeps dep declaration explicit and lets
//     us reuse the graph machinery — one cell → one subscription.
//
//   - The returned dep is a computed cell with `source` as its only
//     static dep. Propagation from `source` reaches it in the SAME
//     tick as any downstream `derive`, and the current element's DOM
//     cell is added / removed as a dep dynamically on each retarget.
//     Because the graph's `dependents` back-edges are the sole
//     propagation channel, dynamic dep mutation is safe as long as
//     the back-edges are kept consistent — this module does that.
//
//   - Invalid selectors (matches nothing / throws in querySelector)
//     fall back to the last known value and emit a console.warn — a
//     transient stale selector during a re-render should not blow up
//     the whole page. Contrast with static `selectorToCell` which
//     throws on registration: THIS one is dynamic by construction.
//
//   - Same-element no-op: if the new selector string matches the
//     SAME element as before, we skip the subscription rewire.
//     Downstream memoization on the value handles the "same element
//     with same value" case for free (makeComputedCell compares with
//     Object.is before notifying).
//
//   - Dispose: releases both the source cell subscription (via the
//     graph node dispose) and any current element's back-edge.

import type { Cell, GraphNode, ReadonlyCell } from "./graph.js";
import { makeComputedCell } from "./graph.js";
import { elementToCell } from "./dom-cell.js";

/**
 * Discriminator brand for `deps.ts` and the DSL resolver to
 * recognize a computed-selector wrapper.
 *
 * @internal
 */
export const COMPUTED_SELECTOR = Symbol.for("@vela/reactive:computed-selector");

export interface ComputedSelector {
  readonly [COMPUTED_SELECTOR]: true;
  /** The proxy cell — a regular graph cell downstream nodes depend on. */
  readonly cell: Cell<string>;
  /** Release the source + current-element subscriptions. Idempotent. */
  dispose(): void;
}

export function isComputedSelector(v: unknown): v is ComputedSelector {
  return (
    typeof v === "object" &&
    v !== null &&
    (v as { [COMPUTED_SELECTOR]?: unknown })[COMPUTED_SELECTOR] === true
  );
}

/**
 * Wrap a reactive selector-string cell as a live dep. Downstream
 * primitives that reference the ComputedSelector see the CURRENT
 * matched element's value; when the selector cell changes, the dep
 * re-targets to whatever the new selector matches.
 *
 * Emits a `console.warn` if a selector is invalid or matches no
 * element — the proxy retains its previous value so a transient bad
 * string during a re-render doesn't propagate `undefined` into the
 * downstream callback.
 */
export function computeSelector(source: ReadonlyCell<string>): ComputedSelector {
  // Per-element subscription bookkeeping. Kept in the outer closure
  // so `retarget` (invoked from the compute cell's computeFn) can
  // swap graph back-edges between old and new element cells.
  let currentEl: Element | null = null;
  let currentElCell: Cell<string> | null = null;
  let lastValue = "";

  // Forward-declare so the compute cell's computeFn can reference
  // `proxy.node` for dep manipulation. Safe: `makeComputedCell` does
  // not invoke computeFn during construction; the first invocation is
  // the explicit `.get()` call below.
  let proxyNode: GraphNode;

  const sourceCell = source as unknown as Cell<unknown>;

  const proxy = makeComputedCell<string>(
    [sourceCell],
    () => {
      const selector = source.get();
      let el: Element | null = null;
      try {
        el = selector ? document.querySelector(selector) : null;
      } catch (err) {
        // eslint-disable-next-line no-console
        console.warn(
          `@vela/reactive: computeSelector received invalid selector '${selector}':`,
          err,
        );
        return lastValue;
      }
      if (!el) {
        // eslint-disable-next-line no-console
        console.warn(
          `@vela/reactive: computeSelector selector '${selector}' matched no element; keeping previous value`,
        );
        return lastValue;
      }
      if (el !== currentEl) {
        // Retarget — rewire graph back-edges so the current element's
        // value cell participates in this proxy's `deps` set, and the
        // proxy participates in the element cell's `dependents` set.
        if (currentElCell && proxyNode) {
          currentElCell.node.dependents.delete(proxyNode);
          (proxyNode.deps as Set<Cell<unknown>>).delete(
            currentElCell as unknown as Cell<unknown>,
          );
        }
        currentEl = el;
        currentElCell = elementToCell(el);
        if (proxyNode) {
          (proxyNode.deps as Set<Cell<unknown>>).add(
            currentElCell as unknown as Cell<unknown>,
          );
          currentElCell.node.dependents.add(proxyNode);
        }
      }
      lastValue = currentElCell!.get();
      return lastValue;
    },
    `computed-selector:${labelOf(source)}`,
  );

  // Capture the node handle so retargets can mutate its deps set.
  proxyNode = (proxy as unknown as { node: GraphNode }).node;

  // Force initial compute so the first back-edge to the element cell
  // is wired now, not lazily on the first downstream flush — a
  // downstream `derive` registered against this ComputedSelector
  // expects the value to reflect the CURRENT matched element on its
  // registration tick.
  proxy.get();

  let disposed = false;
  return {
    [COMPUTED_SELECTOR]: true,
    cell: proxy,
    dispose(): void {
      if (disposed) return;
      disposed = true;
      // The compute cell's own dispose drops the source back-edge and
      // listeners. Then manually unhook the current element's edge
      // (which the base dispose doesn't know about, since it was
      // added dynamically after registration).
      if (currentElCell && proxyNode) {
        currentElCell.node.dependents.delete(proxyNode);
        (proxyNode.deps as Set<Cell<unknown>>).delete(
          currentElCell as unknown as Cell<unknown>,
        );
      }
      proxyNode?.dispose();
      currentEl = null;
      currentElCell = null;
    },
  };
}

function labelOf(source: ReadonlyCell<string>): string {
  // Best-effort label lifted off the underlying graph node (all cells
  // this package produces expose `.node` — external cells might not,
  // in which case fall back to a generic label).
  const withNode = source as unknown as { node?: { label?: string } };
  return withNode.node?.label ?? "external";
}
