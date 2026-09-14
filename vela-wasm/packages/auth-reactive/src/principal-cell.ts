// @vela/auth-reactive — principal cell.
//
// Bridges `@wasmos/auth`'s subscribe surface onto `@vela/reactive`'s
// `ReadonlyCell<T>` primitive so a `derive` / `effect` / `compute`
// can name the current principal as an explicit dependency.
//
// Design:
//
//   - **Framework-neutral.** No React / Vue / Svelte / Angular
//     imports. Framework adapters wrap this cell in their own idiom
//     (`useSyncExternalStore`, `ref`, `writable`, `signal`) rather
//     than reimplementing the bridge.
//
//   - **Read-only.** The auth flow (login / logout / session refresh)
//     is the source of truth; the cell reflects it but does not
//     write it. `principalCell(runtime)` returns a `ReadonlyCell`
//     that participates in the reactive graph as a dep.
//
//   - **Shared, ref-counted subscription.** Two calls to
//     `principalCell(sameRuntime)` share ONE `runtime.subscribe`
//     call. Each call returns a fresh handle whose `dispose()`
//     decrements the shared ref-count; the last dispose releases
//     the underlying auth-runtime listener and drops the cache
//     entry. A page with three components all reading the principal
//     pays for one auth subscription, not three.
//
//   - **Zero coupling to `@vela/reactive`'s internals.** Uses only
//     the public `ReadonlyCell` shape + `makeValueCell` from the
//     `@vela/reactive/graph` subpath export. Never patches into
//     private state.
//
// The auth-runtime contract this bridge depends on is intentionally
// narrower than the full `@wasmos/auth` surface: `getPrincipal()` +
// `subscribe(fn)`. Framework wrappers that manufacture their own
// per-instance auth runtime (rather than the process-global one
// `@wasmos/auth` exports) can implement this contract directly and
// pass it here.

import type { Principal } from "@wasmos/auth";
import type { Cell, ReadonlyCell } from "@vela/reactive/graph";
import { makeValueCell } from "@vela/reactive/graph";

/**
 * The auth-runtime shape this bridge consumes. Matches what the
 * process-global `@wasmos/auth` module exports at the top level
 * (`getPrincipal`, `subscribe`); a per-instance runtime the caller
 * has built for tests or framework isolation implements this
 * interface directly.
 *
 * NOTE: the subscribe listener receives no argument — the notifier
 * is a "something changed, re-read via getPrincipal()" signal. This
 * matches the `@wasmos/auth` `subscribe(() => void)` shape rather
 * than a hypothetical `subscribe((principal) => void)` — the auth
 * runtime is the source of truth for the current value and cells
 * pull-through it on notification.
 */
export interface AuthRuntime {
  getPrincipal(): Principal | undefined;
  subscribe(listener: () => void): () => void;
}

/**
 * The handle returned by `principalCell`. Extends `ReadonlyCell`
 * with a `dispose()` that participates in the shared-subscription
 * ref-count.
 *
 * Multiple concurrent handles for the same runtime read from the
 * SAME underlying cell — `.get()` / `.subscribe(fn)` behavior is
 * indistinguishable across handles. The only per-handle state is
 * the ref-count claim: calling `.dispose()` on one handle does not
 * disturb the other handles' claims.
 */
export interface PrincipalCellHandle extends ReadonlyCell<Principal | null> {
  /**
   * Release this handle's claim on the shared auth-runtime
   * subscription. Idempotent — a second call is a no-op. When the
   * last live handle for a given runtime disposes, the underlying
   * `runtime.subscribe(...)` listener is released and the cache
   * entry is dropped; a fresh `principalCell(runtime)` after that
   * re-subscribes.
   */
  dispose(): void;
}

interface Entry {
  cell: Cell<Principal | null>;
  unsubscribe: () => void;
  refCount: number;
}

// Weak-keyed so a runtime object that goes out of scope does not
// keep its cell + subscription alive forever. Callers who bind
// against the process-global `@wasmos/auth` runtime hold it
// implicitly for the module lifetime; a per-instance runtime GCs
// alongside its owning framework component.
const cache = new WeakMap<AuthRuntime, Entry>();

/**
 * Return a `ReadonlyCell<Principal | null>` that reflects the
 * runtime's current principal and re-emits on every notification.
 *
 * Behavior:
 *   - Initial value is `runtime.getPrincipal() ?? null`.
 *   - Every `runtime.subscribe` notification re-reads the current
 *     principal and, if changed by `Object.is`, propagates through
 *     the reactive graph to dependent nodes.
 *   - Multiple calls for the same runtime share one subscription
 *     and one underlying cell; disposal is ref-counted per handle.
 */
export function principalCell(runtime: AuthRuntime): PrincipalCellHandle {
  let entry = cache.get(runtime);
  if (!entry) {
    const initial: Principal | null = runtime.getPrincipal() ?? null;
    const cell = makeValueCell<Principal | null>(initial, "auth:principal");
    // The listener re-reads through the runtime rather than
    // trusting a listener-argument — the auth surface's contract is
    // "something changed, pull the current value." Keeping this
    // symmetric with the initial-value read means the cell never
    // holds a value the runtime disagrees with.
    const unsubscribe = runtime.subscribe(() => {
      const next: Principal | null = runtime.getPrincipal() ?? null;
      cell.set(next);
    });
    entry = { cell, unsubscribe, refCount: 0 };
    cache.set(runtime, entry);
  }
  entry.refCount += 1;
  const captured = entry;
  let disposed = false;

  // The handle is a facade over the cached cell. It exposes the
  // read-side (`.get`, `.subscribe`) directly and adds `.dispose`
  // for the per-handle ref-count claim. The graph's dep-resolution
  // duck-types on `.node` (see @vela/reactive/deps), so we
  // pass it through — attaching it as a non-enumerable, read-only
  // property keeps the runtime shape identical while the TypeScript
  // surface stays `ReadonlyCell & { dispose }`.
  const handle: PrincipalCellHandle = {
    get: () => captured.cell.get(),
    subscribe: (listener) => captured.cell.subscribe(listener),
    dispose: () => {
      if (disposed) return;
      disposed = true;
      captured.refCount -= 1;
      if (captured.refCount <= 0) {
        captured.unsubscribe();
        // Only clear the cache slot if it still points at OUR entry.
        // A test helper (or a future explicit-reset API) may have
        // orphaned this entry and replaced it with a fresh one; we
        // must not clobber that.
        if (cache.get(runtime) === captured) {
          cache.delete(runtime);
        }
      }
    },
  };
  Object.defineProperty(handle, "node", {
    value: captured.cell.node,
    enumerable: false,
    writable: false,
    configurable: false,
  });
  return handle;
}

/**
 * Test helper — force-drop cached entries for a runtime. Not
 * exported from the barrel; used by the suite so a `describe` that
 * asserts "first call subscribes to the runtime" does not race
 * with a leftover cache entry from a previous test.
 *
 * @internal
 */
export function __resetPrincipalCellCacheForTests(runtime: AuthRuntime): void {
  const entry = cache.get(runtime);
  if (!entry) return;
  entry.unsubscribe();
  cache.delete(runtime);
}
