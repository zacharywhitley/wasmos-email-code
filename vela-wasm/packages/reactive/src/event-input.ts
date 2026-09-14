// @vela/reactive — event delegation as reactive input.
//
// D-014 Phase-2 extension: a cell whose value is driven by DOM
// events matching a delegated selector. One document-level listener
// per (event-type) can back many `eventCell(...)` handles.
//
// Public API:
//
//   const query = eventCell<string>("#search", "input");
//   // → Cell<string>. Downstream `derive` / `effect` / `compute`
//   //   register it as a dep and re-run when a matching input event
//   //   fires. The default extract for `input` / `change` events is
//   //   `(e.target as HTMLInputElement).value`.
//
//   const clicked = eventCell<Event>(".row", "click", (e) => e);
//   // → Cell<Event>. Extractor is explicit; the cell holds the
//   //   Event itself for the deriver to inspect (currentTarget etc.).
//
// Why this belongs in Phase-2:
//   D-014 §Follows-from listed "event delegation as reactive input"
//   as one of four deferred extensions. It composes cleanly with the
//   existing graph: `eventCell` is a plain `Cell<T>` under the hood,
//   so `derive`/`effect`/`compute` don't need per-dep-type awareness.
//
// Delegation strategy:
//   ONE listener per event-type at the document root, keyed in a
//   module-level map so ten `eventCell(_, "click", _)` handles share
//   one native listener. Each handle registers a per-selector matcher;
//   on event, we walk `e.target.closest(selector)` and only fire the
//   handles whose selector matches. This mirrors jQuery-style
//   delegation and keeps the per-eventCell cost negligible.
//
//   Contrast with `dom-cell.ts`: that module wires ONE listener PER
//   element for the "value cell reads DOM value" case. Delegation is
//   the right shape here because a caller often binds against many
//   elements (`eventCell(".row", "click")` matches every row now AND
//   every row appended later) — one document-level listener sees them
//   all without a MutationObserver.
//
// Dispose: `eventCell` returns a Cell<T> augmented with `.dispose()`
// via a discriminator; callers who want to unhook can typecast or
// use the more explicit variant `createEventCell` (below).

import type { Cell } from "./graph.js";
import { makeValueCell } from "./graph.js";

interface Handle {
  selector: string;
  emit(target: Element, event: Event): void;
}

interface DelegatedListener {
  handles: Set<Handle>;
  domListener: EventListener;
}

const delegated = new Map<string, DelegatedListener>();

/**
 * Anything that yields a value for the cell to hold. Default:
 * `.value` for text-input-shaped events, the Event itself otherwise.
 */
export type EventExtractor<T> = (event: Event, target: Element) => T;

export interface EventCell<T> extends Cell<T> {
  /** Stop listening. Idempotent. Safe to call after peer handles for
   * the same event type have already been disposed. */
  dispose(): void;
}

/**
 * Cell driven by delegated DOM events matching `selector`.
 *
 * `extract` defaults to `.value` for events named `"input"` /
 * `"change"` (text-control shape) and to the Event object itself
 * for anything else. Pass an explicit extractor to override.
 */
export function eventCell<T = string>(
  selector: string,
  event: string,
  extract?: EventExtractor<T>,
): EventCell<T> {
  const extractor = (extract ?? defaultExtractor(event)) as EventExtractor<T>;
  const cell = makeValueCell<T>(undefined as unknown as T, `event:${event}:${selector}`);

  let disposed = false;
  const handle: Handle = {
    selector,
    emit(target: Element, ev: Event): void {
      if (disposed) return;
      const value = extractor(ev, target);
      cell.set(value);
    },
  };
  register(event, handle);

  return Object.assign(cell as EventCell<T>, {
    dispose(): void {
      if (disposed) return;
      disposed = true;
      unregister(event, handle);
    },
  });
}

function defaultExtractor(event: string): EventExtractor<unknown> {
  if (event === "input" || event === "change") {
    return (_ev, target) =>
      (target as HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement).value;
  }
  return (ev) => ev;
}

function register(event: string, handle: Handle): void {
  let entry = delegated.get(event);
  if (!entry) {
    const handles = new Set<Handle>();
    const domListener: EventListener = (ev): void => {
      // e.target may be null (Selection change on detached tree, etc.)
      // or a non-Element node (text nodes for some event types). Guard.
      const t = ev.target;
      if (!(t instanceof Element)) return;
      // Fire each matching handle exactly once per event. `closest`
      // walks up the tree, so a delegated selector "#form input"
      // matches even when the click landed on a descendant of the
      // input (e.g. a wrapping label).
      for (const h of handles) {
        const matched = t.closest(h.selector);
        if (matched) h.emit(matched, ev);
      }
    };
    // Use capture: false — matches DOM's normal bubble semantics so a
    // `stopPropagation` upstream can suppress delegation, which is
    // the user's usual expectation.
    document.addEventListener(event, domListener);
    entry = { handles, domListener };
    delegated.set(event, entry);
  }
  entry.handles.add(handle);
}

function unregister(event: string, handle: Handle): void {
  const entry = delegated.get(event);
  if (!entry) return;
  entry.handles.delete(handle);
  if (entry.handles.size === 0) {
    document.removeEventListener(event, entry.domListener);
    delegated.delete(event);
  }
}

/**
 * Test-only: drop all delegated listeners so a test isn't leaked
 * into the next case.
 *
 * @internal
 */
export function __resetEventDelegationForTests(): void {
  for (const [event, entry] of delegated) {
    document.removeEventListener(event, entry.domListener);
    entry.handles.clear();
    delegated.delete(event);
  }
}
