// @vela/reactive — flush scheduler.
//
// Every mutation into a reactive cell schedules its dependents for
// re-run on the next tick. "Tick" defaults to
// `requestAnimationFrame` so a burst of DOM `input` events (typing
// into a field) coalesces into one flush per paint frame — a page
// with 20 derives never runs them 20 × 3 times for a burst of 3
// keystrokes.
//
// The scheduler is a small module rather than inlined rAF calls so
// tests can install a synchronous flush shim (`installSyncScheduler`)
// and drive graph propagations without waiting on paint frames or
// timers.
//
// Contract:
//   - `schedule(node)` — enqueue `node.flush()` for the next tick.
//     Idempotent within a tick: two `schedule(n)` calls before the
//     next tick still yield ONE `n.flush()`.
//   - `flushSync()` — force every queued flush to run now. Test-only
//     but also useful in the bootstrap for the initial hydration
//     pass where "next paint frame" would delay first render by an
//     unnecessary tick.

import type { GraphNode } from "./graph.js";

type TickFn = (cb: () => void) => number | ReturnType<typeof setTimeout>;
type CancelFn = (handle: number | ReturnType<typeof setTimeout>) => void;

const queue = new Set<GraphNode>();
let pendingHandle: number | ReturnType<typeof setTimeout> | null = null;

// requestAnimationFrame is missing in Node (and in happy-dom's older
// releases). Fall back to a microtask-ish `setTimeout(_, 0)` — the
// coalescing behavior is what matters, not the exact scheduling
// primitive.
const defaultTick: TickFn =
  typeof requestAnimationFrame === "function"
    ? (cb) => requestAnimationFrame(cb)
    : (cb) => setTimeout(cb, 0);
const defaultCancel: CancelFn =
  typeof cancelAnimationFrame === "function"
    ? (h) => cancelAnimationFrame(h as number)
    : (h) => clearTimeout(h as ReturnType<typeof setTimeout>);

let tick: TickFn = defaultTick;
let cancel: CancelFn = defaultCancel;

/**
 * Enqueue `node` for its next flush. Idempotent.
 */
export function schedule(node: GraphNode): void {
  queue.add(node);
  if (pendingHandle !== null) return;
  pendingHandle = tick(runQueue);
}

function runQueue(): void {
  pendingHandle = null;
  // Snapshot + clear before iterating so a node whose flush
  // re-schedules a downstream (or itself) still gets picked up on
  // the NEXT tick, not this one — prevents "one keystroke causes
  // 50 flushes" pathologies.
  const nodes = Array.from(queue);
  queue.clear();
  for (const n of nodes) {
    try {
      n.flush();
    } catch (err) {
      // A single failing flush must not swallow the rest of the
      // batch — a page with one broken derive still updates the
      // other derives on the same tick.
      // eslint-disable-next-line no-console
      console.error(
        `@vela/reactive: flush of '${n.label}' threw:`,
        err,
      );
    }
  }
}

/**
 * Force every scheduled flush to run synchronously. Used by:
 *   - the bootstrap layer (`installReactiveOnBoot`) so first paint
 *     already reflects declarative deps.
 *   - the test suite so a `set()` → assertion pair doesn't have to
 *     `await new Promise((r) => setTimeout(r))`.
 */
export function flushSync(): void {
  if (pendingHandle !== null) {
    cancel(pendingHandle);
    pendingHandle = null;
  }
  runQueue();
}

/**
 * Test-only: swap the tick function. Passing `null` restores the
 * default (rAF or setTimeout). This is exported from `./scheduler`
 * but NOT from `./index` so a consuming page can't accidentally
 * install a sync scheduler in production.
 */
export function __installTickForTests(fn: TickFn | null): void {
  tick = fn ?? defaultTick;
  cancel = fn ? (() => undefined) : defaultCancel;
}

/**
 * Test-only: drop everything currently queued. Used by suite
 * teardown so a failing test doesn't leak scheduled flushes into
 * the next case.
 */
export function __resetSchedulerForTests(): void {
  if (pendingHandle !== null) {
    cancel(pendingHandle);
    pendingHandle = null;
  }
  queue.clear();
}
