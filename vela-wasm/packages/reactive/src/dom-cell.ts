// @vela/reactive — DOM-selector cell adapter.
//
// A `derive("#total", ["#qty", "#price"], ...)` call needs the
// `["#qty", "#price"]` list to look and behave like reactive cells
// so the graph substrate (see `./graph.ts`) can treat them
// uniformly with `compute()` results.
//
// This module converts a selector string into a `Cell<string>`:
//
//   1. Resolve the element on registration (throws if missing, per
//      D-014 "authoring failures should be synchronous").
//   2. Read the current value via a shape-appropriate reader
//      (`.value` for form controls, `.textContent` otherwise).
//   3. Subscribe to the DOM event that best matches the element
//      (`input` for text inputs, `change` for checkboxes/selects,
//      `MutationObserver` fallback for plain elements) and call
//      `cell.set(newValue)` on each fire.
//
// Design note: we lazily cache the DOM → cell mapping so repeated
// `derive` calls that reference the same `#qty` share ONE cell —
// otherwise a page with 5 derives on the same input would attach
// 5 event listeners. The cache is keyed by (Element, "value|text").

import type { Cell } from "./graph.js";
import { makeValueCell } from "./graph.js";

interface DomCellCache {
  value: WeakMap<Element, Cell<string>>;
  text: WeakMap<Element, Cell<string>>;
}

const cache: DomCellCache = {
  value: new WeakMap(),
  text: new WeakMap(),
};

/**
 * Resolve a selector to a cell holding its current value. Reused
 * across every `derive`/`effect` that names the same selector.
 *
 * Throws on missing element — a `derive("#total", ["#qty"], ...)`
 * on a page without `#qty` is a bug at authoring time, not a silent
 * no-op at runtime.
 */
export function selectorToCell(selector: string, root: ParentNode = document): Cell<string> {
  const el = root.querySelector(selector);
  if (!el) {
    throw new Error(
      `@vela/reactive: selector '${selector}' matched no element`,
    );
  }
  return elementToCell(el);
}

/**
 * Wrap an already-resolved element as a cell. Framework adapters
 * (React refs, Vue template refs) that already hold the element can
 * bypass the selector step.
 */
export function elementToCell(el: Element): Cell<string> {
  const kind = readerKind(el);
  const bucket = cache[kind];
  const existing = bucket.get(el);
  if (existing) return existing;

  const initial = readValue(el, kind);
  const cell = makeValueCell(initial, `dom:${elementLabel(el)}`);
  bucket.set(el, cell);
  wireDomListener(el, kind, () => {
    const v = readValue(el, kind);
    cell.set(v);
  });
  return cell;
}

type ReaderKind = "value" | "text";

function readerKind(el: Element): ReaderKind {
  const tag = el.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return "value";
  return "text";
}

function readValue(el: Element, kind: ReaderKind): string {
  if (kind === "value") {
    // Casting: only <input>/<textarea>/<select> reach this branch.
    return (el as HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement).value;
  }
  return el.textContent ?? "";
}

function wireDomListener(el: Element, kind: ReaderKind, notify: () => void): void {
  if (kind === "value") {
    // `input` fires per keystroke for text-like controls; `change`
    // covers the checkbox / radio / select cases where `input`
    // isn't dispatched consistently across every browser.
    el.addEventListener("input", notify);
    el.addEventListener("change", notify);
    return;
  }
  // Plain elements: watch the subtree via MutationObserver. Cheaper
  // than polling; scoped to characterData + childList so we don't
  // wake up on attribute mutations the caller doesn't care about.
  if (typeof MutationObserver !== "undefined") {
    const observer = new MutationObserver(() => notify());
    observer.observe(el, {
      childList: true,
      characterData: true,
      subtree: true,
    });
  }
}

/**
 * Write a value into a DOM element per its shape. Used by `derive`
 * to apply the computed result — mirrors the read side so
 * `<input>` → `.value` and everything else → `.textContent`.
 */
export function writeValue(el: Element, next: unknown): void {
  const kind = readerKind(el);
  const s = next == null ? "" : String(next);
  if (kind === "value") {
    (el as HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement).value = s;
    return;
  }
  if (el.textContent !== s) el.textContent = s;
}

function elementLabel(el: Element): string {
  if (el.id) return `#${el.id}`;
  return el.tagName.toLowerCase();
}

/**
 * Test-only: drop cached DOM cells so the next selectorToCell()
 * call starts fresh. Necessary because a `describe` block that
 * rewrites `document.body.innerHTML` invalidates the WeakMap keys
 * from the previous test.
 *
 * @internal
 */
export function __resetDomCellCacheForTests(): void {
  cache.value = new WeakMap();
  cache.text = new WeakMap();
}
