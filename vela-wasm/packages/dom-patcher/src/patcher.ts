// DomPatcher — orchestrates two-phase apply, rAF batching, version
// tracking, and cache lifecycle.
//
// Phase A (synchronous, in applyPatch):
//   - Version check against `queuedVersion` (see below).
//   - Per-op validation: security allow-lists, subtree invariants,
//     cache lookups. Any failure returns a discriminated PatchResult
//     without touching the DOM.
//   - For subtree-carrying ops (insert-before, append-child,
//     replace-node): build a detached DOM subtree.
//   - Bundle every op's resolved refs + prebuilt subtrees into a
//     `PatchTask` and enqueue.
//
// Phase B (in a queued animation frame, in `drain`):
//   - Walk each task's resolved ops, mutate the DOM, update the
//     cache. Any thrown error (which would only come from an
//     external mutation of the controlled region) marks the patcher
//     poisoned; subsequent applyPatch calls return
//     kind: 'malformed'.
//
// Version model:
//   - `committedVersion` — version after the last drained patch.
//   - `queuedVersion`    — version after the last successfully
//                          enqueued patch (may be ahead of
//                          committedVersion when the queue is not
//                          yet drained).
//   Version-gap check compares patch.fromVersion against
//   queuedVersion so callers can stack multiple ordered patches in
//   one frame without waiting for drain.

import type {
  NodeId,
  PatchOperation,
  PatchSet,
  Subtree,
  ViewSnapshot,
} from "@wasmos/protocol";
import { NodeCache } from "./lookup.js";
import {
  buildSubtree,
  BuildError,
  type BuiltSubtree,
} from "./build.js";
import { hydrateWalk, type HydrateNodeExpectation } from "./hydrate.js";
import {
  ALLOWED_STATE_MARKERS,
  checkOpSecurity,
  checkSubtreeInvariants,
  type SecurityViolation,
} from "./validate.js";
import {
  applyOp,
  resolveBefore,
  type ApplyContext,
  type ResolvedOp,
} from "./apply.js";

/// Union the built-in state-marker allow-list with any consumer-
/// supplied additions. Empty / undefined additions yield the
/// built-in set unchanged; duplicates are silently deduped by the
/// Set. Called once per mount from the constructor.
function mergeStateMarkers(
  additional: readonly string[] | undefined,
): ReadonlySet<string> {
  if (additional === undefined || additional.length === 0) {
    return ALLOWED_STATE_MARKERS;
  }
  const merged = new Set<string>(ALLOWED_STATE_MARKERS);
  for (const m of additional) merged.add(m);
  return merged;
}

export type PatchResult =
  | { ok: true; versionApplied: bigint }
  | { ok: false; kind: "version-gap"; expected: bigint; got: bigint }
  | { ok: false; kind: "security"; violations: SecurityViolation[] }
  | { ok: false; kind: "invalid-ref"; nodeId: string }
  | { ok: false; kind: "malformed"; message: string };

export type PatcherAuditEvent =
  | { kind: "mounted"; view: string; version: bigint }
  | {
      kind: "patch-applied";
      view: string;
      fromVersion: bigint;
      toVersion: bigint;
      opCount: number;
    }
  | {
      kind: "patch-rejected";
      view: string;
      fromVersion: bigint;
      result: Exclude<PatchResult, { ok: true }>;
    }
  | { kind: "poisoned"; message: string }
  | { kind: "warning"; message: string }
  | { kind: "torn-down" };

export interface MountOptions {
  onAudit?: (event: PatcherAuditEvent) => void;
  /**
   * Additional attribute names the guest is allowed to toggle on the
   * mount root via `set-state-marker`, on top of the built-in
   * `ALLOWED_STATE_MARKERS` list (`wasmos-pending`, `wasmos-connected`,
   * ...). Framework adapters register the markers their idiom needs
   * to see reflected on the host — e.g. `@wasmos/htmx` may want
   * `data-htmx-swapping`, `@wasmos/angular` may want
   * `data-angular-loading`, and Playwright specs commonly key off
   * `data-testid`.
   *
   * ## What a state marker is
   * `set-state-marker` toggles a boolean attribute (attribute present
   * or absent, no value) on the *mount root* — the `HTMLElement`
   * passed to `DomPatcher.mount`. It is intentionally distinct from
   * `set-attribute`, which targets a cached descendant and carries a
   * string value. State markers are the guest's channel for
   * lifecycle-shaped signals ("pending", "connected", ...) that
   * consumers hook via CSS or query selectors.
   *
   * ## Preservation across ReplaceNode
   * State markers live on the mount root. The mount root itself is
   * never a `replace-node` target — that op operates on cached
   * descendants (an internal element/text node) — so a marker
   * toggled via `set-state-marker` is preserved unchanged across
   * any amount of subtree churn from `replace-node`, `remove-node`,
   * `append-child`, or `insert-before`. Consumer-registered markers
   * get the same guarantee: once the guest toggles one on, it stays
   * on until the guest toggles it off (or `teardown()` is called).
   *
   * ## Enforcement
   * The list is a strict allow-list: unknown markers warn and are
   * skipped (see `apply.ts::applyStateMarker`). Providing a marker
   * here does NOT weaken any other security check — the value is
   * always the empty presence-flag, forbidden-tag / forbidden-attr
   * rules still apply to `set-attribute`, and consumers cannot use
   * this hook to smuggle event-handler names past the security
   * gate.
   *
   * Duplicates and overlap with the built-in list are silently
   * ignored (a `Set` union). An empty array is equivalent to
   * omitting the field.
   */
  additionalStateMarkers?: readonly string[];
}

interface PatchTask {
  view: string;
  fromVersion: bigint;
  toVersion: bigint;
  ops: ResolvedOp[];
}

/// Choose a scheduler that works in both browsers (rAF) and Node
/// (queueMicrotask). The test escape hatch (`flush`) bypasses either
/// choice.
type FrameId = number | ReturnType<typeof queueMicrotask> | null;
const RAF: (cb: () => void) => number = (() => {
  if (typeof globalThis.requestAnimationFrame === "function") {
    return globalThis.requestAnimationFrame.bind(globalThis);
  }
  // Fallback for headless environments — jsdom in test runners and
  // Node itself. queueMicrotask returns void, so we synthesise a
  // counter-based id that cancelAnimationFrame will accept as a
  // no-op (there's nothing to cancel; the microtask already
  // fired-or-will-fire).
  let counter = 0;
  return (cb: () => void): number => {
    counter += 1;
    queueMicrotask(cb);
    return counter;
  };
})();
const CANCEL_RAF: (id: number) => void = (() => {
  if (typeof globalThis.cancelAnimationFrame === "function") {
    return globalThis.cancelAnimationFrame.bind(globalThis);
  }
  return () => {
    // No-op; microtask can't be cancelled — see RAF fallback above.
  };
})();

export interface HydrateViewMeta {
  /** view-id (matches `ViewMetadata.id` / `ResumeDescriptor.view.id`). */
  view: string;
  /** version the pre-rendered HTML corresponds to (bigint). */
  version: bigint;
}

export type HydrateError =
  | { ok: false; kind: "missing-node"; nodeId: string; message: string }
  | { ok: false; kind: "unmatched-comment"; nodeId?: string; message: string }
  | { ok: false; kind: "duplicate-id"; nodeId: string; message: string }
  | { ok: false; kind: "shape"; message: string };

export class DomPatcher {
  readonly #root: HTMLElement;
  readonly #cache: NodeCache;
  readonly #onAudit: (event: PatcherAuditEvent) => void;
  readonly #view: string;
  readonly #stateMarkers: ReadonlySet<string>;
  #committedVersion: bigint;
  #queuedVersion: bigint;
  readonly #queue: PatchTask[] = [];
  #rafHandle: FrameId = null;
  #poisoned = false;
  #torn = false;

  private constructor(
    root: HTMLElement,
    seed: { view: string; version: bigint; cache?: NodeCache },
    options: MountOptions,
  ) {
    this.#root = root;
    this.#cache = seed.cache ?? new NodeCache();
    this.#onAudit = options.onAudit ?? (() => {});
    this.#view = seed.view;
    this.#committedVersion = seed.version;
    this.#queuedVersion = seed.version;
    this.#stateMarkers = mergeStateMarkers(options.additionalStateMarkers);
  }

  /// Render the initial snapshot into `root` (replacing existing
  /// children), seed the cache, and return the patcher.
  static mount(
    root: HTMLElement,
    snapshot: ViewSnapshot,
    options: MountOptions = {},
  ): DomPatcher {
    const invariantErr = checkSubtreeInvariants(snapshot.tree);
    if (invariantErr !== null) {
      throw new Error(`DomPatcher.mount: ${invariantErr.message}`);
    }
    const patcher = new DomPatcher(
      root,
      { view: snapshot.view, version: snapshot.version },
      options,
    );
    let built: BuiltSubtree;
    try {
      built = buildSubtree(snapshot.tree);
    } catch (err) {
      const msg = err instanceof BuildError ? err.reason : String(err);
      throw new Error(`DomPatcher.mount: ${msg}`);
    }
    root.replaceChildren(built.root);
    patcher.#cache.merge(built.cache);
    patcher.#onAudit({
      kind: "mounted",
      view: snapshot.view,
      version: snapshot.version,
    });
    return patcher;
  }

  /// D-008: adopt an existing SSR'd subtree.
  ///
  /// Walks `root`, rebuilds NodeCache from `data-wnid` attributes on
  /// elements and `<!--wnid:X-->…<!--/wnid:X-->` comment brackets on
  /// text nodes. Seeds committed/queuedVersion from `viewMeta`.
  /// Does NOT call `replaceChildren` — the whole point is to reuse
  /// the DOM the server already painted.
  ///
  /// `nodeIdMap` is the descriptor's `nodes: NodeIdEntry[]` list. The
  /// walker uses it to verify every expected id was found; a
  /// mismatch fails hydration loudly rather than silently proceeding
  /// against a divergent DOM.
  ///
  /// Returns either the patcher (success) or a `HydrateError`
  /// discriminated union (failure). Success paths audit `mounted`
  /// with the seeded version.
  static hydrate(
    root: HTMLElement,
    viewMeta: HydrateViewMeta,
    nodeIdMap: readonly HydrateNodeExpectation[],
    options: MountOptions = {},
  ): DomPatcher | HydrateError {
    const walked = hydrateWalk(root, [...nodeIdMap]);
    if (!walked.ok) {
      // Types line up — hydrateWalk uses the same error shape.
      return walked as HydrateError;
    }
    const patcher = new DomPatcher(
      root,
      { view: viewMeta.view, version: viewMeta.version, cache: walked.cache },
      options,
    );
    patcher.#onAudit({
      kind: "mounted",
      view: viewMeta.view,
      version: viewMeta.version,
    });
    return patcher;
  }

  getVersion(): bigint {
    return this.#committedVersion;
  }

  applyPatch(patch: PatchSet): PatchResult {
    if (this.#torn) {
      return this.#reject(patch, {
        ok: false,
        kind: "malformed",
        message: "patcher has been torn down",
      });
    }
    if (this.#poisoned) {
      return this.#reject(patch, {
        ok: false,
        kind: "malformed",
        message: "patcher is poisoned; re-mount required",
      });
    }
    if (patch.fromVersion !== this.#queuedVersion) {
      return this.#reject(patch, {
        ok: false,
        kind: "version-gap",
        expected: this.#queuedVersion,
        got: patch.fromVersion,
      });
    }

    // Phase A: validate + resolve all ops. On the first failure we
    // return without enqueuing anything, per the atomicity contract.
    const resolved: ResolvedOp[] = [];
    const securityViolations: SecurityViolation[] = [];
    for (let i = 0; i < patch.operations.length; i += 1) {
      const op = patch.operations[i];
      if (op === undefined) continue; // noUncheckedIndexedAccess guard
      securityViolations.push(...checkOpSecurity(op, i));
      const resolvedOp = this.#resolveOp(op, i, patch);
      if ("err" in resolvedOp) {
        // Prefer security-fail feedback if any op tripped a rule;
        // caller policy for security != caller policy for invalid-ref.
        if (securityViolations.length > 0) {
          return this.#reject(patch, {
            ok: false,
            kind: "security",
            violations: securityViolations,
          });
        }
        return this.#reject(patch, resolvedOp.err);
      }
      resolved.push(resolvedOp.ok);
    }
    if (securityViolations.length > 0) {
      return this.#reject(patch, {
        ok: false,
        kind: "security",
        violations: securityViolations,
      });
    }

    const task: PatchTask = {
      view: patch.view,
      fromVersion: patch.fromVersion,
      toVersion: patch.toVersion,
      ops: resolved,
    };
    this.#queue.push(task);
    this.#queuedVersion = patch.toVersion;
    this.#schedule();
    return { ok: true, versionApplied: patch.toVersion };
  }

  /// Drain the pending queue synchronously. Test escape hatch —
  /// browser callers use rAF batching. Safe to call even when no
  /// batch is pending (no-op).
  flush(): void {
    if (this.#rafHandle !== null && typeof this.#rafHandle === "number") {
      CANCEL_RAF(this.#rafHandle);
    }
    this.#rafHandle = null;
    this.#drain();
  }

  teardown(): void {
    if (this.#rafHandle !== null && typeof this.#rafHandle === "number") {
      CANCEL_RAF(this.#rafHandle);
    }
    this.#rafHandle = null;
    this.#queue.length = 0;
    this.#cache.clear();
    this.#torn = true;
    this.#onAudit({ kind: "torn-down" });
  }

  #schedule(): void {
    if (this.#rafHandle !== null) return;
    this.#rafHandle = RAF(() => {
      this.#rafHandle = null;
      this.#drain();
    });
  }

  #drain(): void {
    const ctx: ApplyContext = {
      cache: this.#cache,
      root: this.#root,
      warn: (msg) => this.#onAudit({ kind: "warning", message: msg }),
      stateMarkers: this.#stateMarkers,
    };
    while (this.#queue.length > 0) {
      if (this.#poisoned) {
        this.#queue.length = 0;
        break;
      }
      const task = this.#queue.shift();
      if (task === undefined) break; // noUncheckedIndexedAccess guard
      try {
        for (const op of task.ops) applyOp(op, ctx);
        this.#committedVersion = task.toVersion;
        this.#onAudit({
          kind: "patch-applied",
          view: task.view,
          fromVersion: task.fromVersion,
          toVersion: task.toVersion,
          opCount: task.ops.length,
        });
      } catch (err) {
        const message =
          err instanceof Error ? err.message : String(err);
        this.#poisoned = true;
        this.#onAudit({
          kind: "poisoned",
          message: `mid-Phase-B failure: ${message}`,
        });
        // Reset queuedVersion so subsequent enqueue attempts return
        // 'malformed' (via the poison check) rather than
        // 'version-gap' — the poison message is more informative.
        break;
      }
    }
  }

  #reject(
    patch: PatchSet,
    result: Exclude<PatchResult, { ok: true }>,
  ): PatchResult {
    this.#onAudit({
      kind: "patch-rejected",
      view: patch.view,
      fromVersion: patch.fromVersion,
      result,
    });
    return result;
  }

  /// Look up cache references + build detached subtrees for one op.
  /// Returns either the resolved op ready for Phase B, or a
  /// PatchResult err ready to return from applyPatch.
  #resolveOp(
    op: PatchOperation,
    opIndex: number,
    patch: PatchSet,
  ):
    | { ok: ResolvedOp }
    | { err: Exclude<PatchResult, { ok: true }> } {
    switch (op.tag) {
      case "set-text": {
        const targetNode = this.#cache.get(op.val.node);
        if (targetNode === undefined) return this.#invalidRef(op.val.node);
        if (!(targetNode instanceof Text)) {
          return this.#malformed(
            `set-text: node '${op.val.node}' is not a text node at op ${opIndex}`,
          );
        }
        return {
          ok: { kind: "set-text", targetNode, value: op.val.value },
        };
      }
      case "set-attribute": {
        const el = this.#elementRef(op.val.node);
        if ("err" in el) return el;
        return {
          ok: {
            kind: "set-attribute",
            targetElement: el.ok,
            name: op.val.attribute,
            value: op.val.value,
          },
        };
      }
      case "remove-attribute": {
        const el = this.#elementRef(op.val.node);
        if ("err" in el) return el;
        return {
          ok: {
            kind: "remove-attribute",
            targetElement: el.ok,
            name: op.val.attribute,
          },
        };
      }
      case "set-property": {
        const el = this.#elementRef(op.val.node);
        if ("err" in el) return el;
        return {
          ok: {
            kind: "set-property",
            targetElement: el.ok,
            property: op.val.property,
            value: op.val.value,
          },
        };
      }
      case "insert-before": {
        const parent = this.#elementRef(op.val.parent);
        if ("err" in parent) return parent;
        // Validate `before` is a child of `parent` when provided.
        let beforeNode: Node | null = null;
        if (op.val.before !== undefined) {
          const b = this.#cache.get(op.val.before);
          if (b === undefined) return this.#invalidRef(op.val.before);
          if (b.parentNode !== parent.ok) {
            return this.#malformed(
              `insert-before: 'before' node '${op.val.before}' is not a child of parent '${op.val.parent}' at op ${opIndex}`,
            );
          }
          beforeNode = b;
        }
        const built = this.#tryBuild(op.val.insert, opIndex);
        if ("err" in built) return built;
        return {
          ok: {
            kind: "insert-before",
            parent: parent.ok,
            before: beforeNode,
            built: built.ok,
          },
        };
      }
      case "append-child": {
        const parent = this.#elementRef(op.val.parent);
        if ("err" in parent) return parent;
        const built = this.#tryBuild(op.val.insert, opIndex);
        if ("err" in built) return built;
        return {
          ok: {
            kind: "append-child",
            parent: parent.ok,
            built: built.ok,
          },
        };
      }
      case "remove-node": {
        const target = this.#cache.get(op.val.node);
        if (target === undefined) return this.#invalidRef(op.val.node);
        return { ok: { kind: "remove-node", targetNode: target } };
      }
      case "replace-node": {
        const old = this.#cache.get(op.val.old);
        if (old === undefined) return this.#invalidRef(op.val.old);
        const built = this.#tryBuild(op.val.replace, opIndex);
        if ("err" in built) return built;
        return {
          ok: { kind: "replace-node", oldNode: old, built: built.ok },
        };
      }
      case "move-node": {
        const target = this.#cache.get(op.val.node);
        if (target === undefined) return this.#invalidRef(op.val.node);
        const parent = this.#elementRef(op.val.parent);
        if ("err" in parent) return parent;
        let beforeNode: Node | null = null;
        if (op.val.before !== undefined) {
          const b = this.#cache.get(op.val.before);
          if (b === undefined) return this.#invalidRef(op.val.before);
          if (b.parentNode !== parent.ok) {
            return this.#malformed(
              `move-node: 'before' node '${op.val.before}' is not a child of parent '${op.val.parent}' at op ${opIndex}`,
            );
          }
          beforeNode = b;
        }
        return {
          ok: {
            kind: "move-node",
            targetNode: target,
            parent: parent.ok,
            before: beforeNode,
          },
        };
      }
      case "set-class-token": {
        const el = this.#elementRef(op.val.node);
        if ("err" in el) return el;
        return {
          ok: {
            kind: "set-class-token",
            targetElement: el.ok,
            token: op.val.token,
          },
        };
      }
      case "remove-class-token": {
        const el = this.#elementRef(op.val.node);
        if ("err" in el) return el;
        return {
          ok: {
            kind: "remove-class-token",
            targetElement: el.ok,
            token: op.val.token,
          },
        };
      }
      case "set-state-marker": {
        // Marker allow-list check is warn+skip at apply time; here
        // we only reject if the marker is a blatantly-malformed
        // empty string (which the WIT can't refuse but shouldn't
        // reach the toggleAttribute call).
        if (op.val.marker.length === 0) {
          return this.#malformed(
            `set-state-marker: empty marker name at op ${opIndex}`,
          );
        }
        // The effective allow-list — built-in ALLOWED_STATE_MARKERS
        // ∪ MountOptions.additionalStateMarkers — is enforced in
        // apply.ts::applyStateMarker (warn+skip on miss). We keep
        // Phase A permissive here so a consumer that legitimately
        // extends the list at mount time doesn't get its ops
        // rejected before Phase B even sees them.
        return {
          ok: {
            kind: "set-state-marker",
            marker: op.val.marker,
            present: op.val.present,
          },
        };
      }
    }
    // Exhaustiveness — the discriminated-union switch above must
    // cover every arm.
    return this.#malformed(
      `unknown op tag at op ${opIndex} of patch view=${patch.view}`,
    );
  }

  #elementRef(
    id: NodeId,
  ): { ok: Element } | { err: Exclude<PatchResult, { ok: true }> } {
    const node = this.#cache.get(id);
    if (node === undefined) return this.#invalidRef(id);
    if (!(node instanceof Element)) {
      return this.#malformed(
        `expected an element for node '${id}' but found a text node`,
      );
    }
    return { ok: node };
  }

  #tryBuild(
    subtree: Subtree,
    opIndex: number,
  ):
    | { ok: BuiltSubtree }
    | { err: Exclude<PatchResult, { ok: true }> } {
    const invariantErr = checkSubtreeInvariants(subtree);
    if (invariantErr !== null) {
      return this.#malformed(
        `${invariantErr.message} (op ${opIndex})`,
      );
    }
    try {
      // Also reject subtrees whose root or any node id collides with
      // an already-cached id — that would silently overwrite an
      // existing DOM node's mapping and the merge step would leave
      // the DOM inconsistent.
      const built = buildSubtree(subtree);
      for (const id of built.cache.keys()) {
        if (this.#cache.has(id)) {
          return this.#malformed(
            `subtree at op ${opIndex} contains id '${id}' which already exists in the cache`,
          );
        }
      }
      return { ok: built };
    } catch (err) {
      const msg = err instanceof BuildError ? err.reason : String(err);
      return this.#malformed(`build failed at op ${opIndex}: ${msg}`);
    }
  }

  #invalidRef(nodeId: string): {
    err: Exclude<PatchResult, { ok: true }>;
  } {
    return {
      err: { ok: false, kind: "invalid-ref", nodeId },
    };
  }

  #malformed(message: string): {
    err: Exclude<PatchResult, { ok: true }>;
  } {
    return { err: { ok: false, kind: "malformed", message } };
  }
}

// Re-export the auxiliary types the public surface names — index.ts
// re-exports these onward. `resolveBefore` is not part of the public
// surface but the `apply.ts` module needed it during Phase B; kept
// there.
export type { ResolvedOp } from "./apply.js";
void resolveBefore;
