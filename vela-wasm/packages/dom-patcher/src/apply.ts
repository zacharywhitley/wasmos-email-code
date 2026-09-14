// Phase B — commit resolved ops to the DOM. Each `ResolvedOp` was
// produced by Phase A (patcher.ts): every DOM reference has been
// looked up in the cache and every subtree-carrying op has its
// detached DOM subtree prebuilt. Phase B walks the resolved-op list
// in order, does the DOM mutation, and updates the patcher cache.

import type { NodeId } from "@wasmos/protocol";
import type { NodeCache } from "./lookup.js";
import type { BuiltSubtree } from "./build.js";
import { coercePropertyValue } from "./validate.js";

export type ResolvedOp =
  | { kind: "set-text"; targetNode: Text; value: string }
  | { kind: "set-attribute"; targetElement: Element; name: string; value: string }
  | { kind: "remove-attribute"; targetElement: Element; name: string }
  | {
      kind: "set-property";
      targetElement: Element;
      property: string;
      value: import("@wasmos/protocol").PropertyValue;
    }
  | {
      kind: "insert-before";
      parent: Element;
      before: Node | null;
      built: BuiltSubtree;
    }
  | { kind: "append-child"; parent: Element; built: BuiltSubtree }
  | { kind: "remove-node"; targetNode: Element | Text }
  | {
      kind: "replace-node";
      oldNode: Element | Text;
      built: BuiltSubtree;
    }
  | {
      kind: "move-node";
      targetNode: Element | Text;
      parent: Element;
      before: Node | null;
    }
  | { kind: "set-class-token"; targetElement: Element; token: string }
  | { kind: "remove-class-token"; targetElement: Element; token: string }
  | { kind: "set-state-marker"; marker: string; present: boolean };

export interface ApplyContext {
  cache: NodeCache;
  root: HTMLElement;
  warn: (msg: string) => void;
  /// Effective state-marker allow-list for this patcher instance —
  /// built-in `ALLOWED_STATE_MARKERS` merged with the consumer-
  /// supplied `additionalStateMarkers` at mount time (see
  /// `MountOptions` in patcher.ts). Kept on the context so
  /// `applyStateMarker` doesn't need to reach back into the patcher.
  stateMarkers: ReadonlySet<string>;
}

/// Apply one resolved op to the DOM. Runs inside a Phase B batch;
/// unhandled exceptions escape to the patcher, which catches and
/// poisons itself.
export function applyOp(op: ResolvedOp, ctx: ApplyContext): void {
  switch (op.kind) {
    case "set-text":
      op.targetNode.data = op.value;
      break;
    case "set-attribute":
      op.targetElement.setAttribute(op.name, op.value);
      break;
    case "remove-attribute":
      op.targetElement.removeAttribute(op.name);
      break;
    case "set-property":
      applySetProperty(op.targetElement, op.property, op.value, ctx.warn);
      break;
    case "insert-before":
      op.parent.insertBefore(op.built.root, op.before);
      ctx.cache.merge(op.built.cache);
      break;
    case "append-child":
      op.parent.appendChild(op.built.root);
      ctx.cache.merge(op.built.cache);
      break;
    case "remove-node":
      ctx.cache.evictSubtree(op.targetNode);
      op.targetNode.remove();
      break;
    case "replace-node":
      ctx.cache.evictSubtree(op.oldNode);
      op.oldNode.replaceWith(op.built.root);
      ctx.cache.merge(op.built.cache);
      break;
    case "move-node":
      // Native insertBefore preserves focus, selection, IME state,
      // media playback — the whole reason move-node exists as a
      // distinct op instead of remove+insert.
      op.parent.insertBefore(op.targetNode, op.before);
      break;
    case "set-class-token":
      op.targetElement.classList.add(op.token);
      break;
    case "remove-class-token":
      op.targetElement.classList.remove(op.token);
      break;
    case "set-state-marker":
      applyStateMarker(op.marker, op.present, ctx);
      break;
  }
}

function applySetProperty(
  el: Element,
  property: string,
  value: import("@wasmos/protocol").PropertyValue,
  warn: (msg: string) => void,
): void {
  const outcome = coercePropertyValue(property, value);
  if (!outcome.ok) {
    // Unknown property, wrong-typed value, or a bigint outside the
    // safe-integer range: warn+skip instead of letting the raw value
    // reach the DOM setter and poison Phase B (e.g. a bigint hitting
    // `.selectedIndex` throws `TypeError: Cannot convert a BigInt
    // value to a number`, which escapes the drain loop).
    warn(outcome.message);
    return;
  }
  // Property access on an Element is untyped by design — the DOM
  // exposes properties as a string-indexed bag. This is the one place
  // in the crate where we cast explicitly.
  (el as unknown as Record<string, unknown>)[property] = outcome.value;
}

function applyStateMarker(
  marker: string,
  present: boolean,
  ctx: ApplyContext,
): void {
  if (!ctx.stateMarkers.has(marker)) {
    ctx.warn(`set-state-marker: '${marker}' is not in the allow-list; skipping`);
    return;
  }
  ctx.root.toggleAttribute(marker, present);
}

/// Convenience: turn a `NodeId | undefined` "before" hint into the
/// `Node | null` the DOM APIs actually take. The `undefined` case
/// is the WIT wire form for "append at the end"; the cache-lookup
/// case is validated in Phase A (a missing id would have surfaced as
/// invalid-ref earlier).
export function resolveBefore(
  cache: NodeCache,
  before: NodeId | undefined,
): Node | null {
  if (before === undefined) return null;
  const node = cache.get(before);
  return node ?? null;
}
