// @wasmos/notifications — reactive adapter.
//
// Bridges the `Notifications` interface's subscribe surface + list
// verb onto `@vela/reactive`'s `ReadonlyCell<T>` primitive so a
// `derive` / `effect` / `compute` can name the latest notification
// or the unread count as an explicit dependency.
//
// Design:
//
//   - **Framework-neutral.** No React / Vue / Svelte / Angular
//     imports. Framework adapters wrap the returned cell in their
//     own idiom (`useSyncExternalStore`, `ref`, `writable`,
//     `signal`) rather than reimplementing the bridge.
//
//   - **Read-only.** The store is the source of truth; the cell
//     reflects it but does not write it. `notificationCell(store,
//     principal)` returns a `ReadonlyCell` that participates in the
//     reactive graph as a dep.
//
//   - **Shared, ref-counted subscription.** Two calls to
//     `notificationCell(sameStore, samePrincipal)` share ONE
//     `store.subscribe` call. Each call returns a fresh handle whose
//     `dispose()` decrements the shared ref-count; the last dispose
//     releases the underlying subscription and drops the cache
//     entry. A page with three components all reading the latest
//     notification for a principal pays for one subscribe, not
//     three. Same shape `@vela/auth-reactive/principal-cell` uses.
//
//   - **Zero coupling to `@vela/reactive`'s internals.** Uses only
//     the public `ReadonlyCell` shape + `makeValueCell` from the
//     `@vela/reactive/graph` subpath export. Never patches into
//     private state.
//
//   - **Two cells, one subscription.** `notificationCell` returns
//     the latest notification (or `null` if none has arrived yet);
//     `unreadCountCell` returns the number of unread notifications
//     as of the last store-observed touch (post / mark-read /
//     mark-all-read / delete). Both share the same underlying pull
//     loop against `store.subscribe(principal)` — a caller who
//     wants both pays for one subscribe.

import type { Cell, ReadonlyCell } from "@vela/reactive/graph";
import { makeValueCell } from "@vela/reactive/graph";
import type { Notification } from "./types.js";
import type { Notifications, Subscription } from "./notifications.js";

/**
 * Handle returned by `notificationCell` / `unreadCountCell`. Extends
 * `ReadonlyCell` with a `dispose()` that participates in the shared-
 * subscription ref-count.
 *
 * Multiple concurrent handles for the same (store, principal) read
 * from the SAME underlying cell — `.get()` / `.subscribe(fn)` behavior
 * is indistinguishable across handles. The only per-handle state is
 * the ref-count claim: calling `.dispose()` on one handle does not
 * disturb the other handles' claims.
 */
export interface NotificationCellHandle<T> extends ReadonlyCell<T> {
  /**
   * Release this handle's claim on the shared store subscription.
   * Idempotent — a second call is a no-op. When the last live
   * handle for a given (store, principal) disposes, the underlying
   * subscription is closed and the cache entry is dropped; a fresh
   * cell call after that re-subscribes.
   */
  dispose(): void;
}

/**
 * The cell values a single subscription drives. Two subpaths on the
 * same underlying pull loop: `latest` (most recent notification for
 * the principal) and `unreadCount` (count of unread notifications).
 * Kept as one entry so both cells share one subscribe + one initial
 * `listNotifications` call.
 */
interface Entry {
  latestCell: Cell<Notification | null>;
  unreadCountCell: Cell<number>;
  subscription: Subscription;
  refCount: number;
  /** Local shadow of the current unread notifications, indexed by
   * id. Kept so `unreadCount` can update in-place without a full
   * re-list on every mark-read (which the store's subscribe stream
   * doesn't itself fire). */
  unread: Map<string, Notification>;
  /** True once dispose has been called + the underlying resources
   * torn down. Prevents a second dispose from running the teardown
   * twice. */
  disposed: boolean;
}

/**
 * A composite key so the WeakMap cache distinguishes (store, principal)
 * pairs. A single store may host multiple principals in the same page
 * (a superuser viewing another user's notifications on an admin
 * page), and each principal has its own subscribe stream.
 *
 * `WeakMap<Notifications, Map<principal, Entry>>` — the outer key
 * weak-holds the store so a store that goes out of scope doesn't
 * keep its subscriptions alive forever.
 */
const cache = new WeakMap<Notifications, Map<string, Entry>>();

function entryFor(store: Notifications, principal: string): Entry {
  let byPrincipal = cache.get(store);
  if (!byPrincipal) {
    byPrincipal = new Map();
    cache.set(store, byPrincipal);
  }
  let entry = byPrincipal.get(principal);
  if (!entry) {
    const latestCell = makeValueCell<Notification | null>(null, `notifications:latest:${principal}`);
    const unreadCountCell = makeValueCell<number>(0, `notifications:unreadCount:${principal}`);
    const unread = new Map<string, Notification>();
    const subscription = store.subscribe(principal);
    entry = {
      latestCell,
      unreadCountCell,
      subscription,
      refCount: 0,
      unread,
      disposed: false,
    };
    // Seed with a one-shot list so the count reflects existing
    // unread rows immediately (not just those that arrive after
    // subscribe). Fire-and-forget — a rejection on the initial list
    // is not fatal, the subscribe loop still runs.
    void store
      .listNotifications(principal, { onlyUnread: true, limit: undefined, sinceMs: undefined })
      .then((initial) => {
        if (entry?.disposed) return;
        for (const n of initial) {
          unread.set(n.id, n);
        }
        unreadCountCell.set(unread.size);
      })
      .catch(() => {
        // Silent — initial list failure leaves counts at 0.
      });
    // Start the pull loop — every accepted notification updates the
    // latest cell AND the unread map + count.
    void (async () => {
      const captured = entry;
      if (!captured) return;
      while (!captured.disposed) {
        let n: Notification;
        try {
          n = await captured.subscription.next();
        } catch {
          // On any terminal error (close, backend disconnect), stop
          // the loop. Cells retain their last value. Downstream
          // callers who care about the terminal state observe it
          // via their own subscribe or via `dispose()`.
          break;
        }
        if (captured.disposed) break;
        captured.latestCell.set(n);
        if (!n.read) {
          captured.unread.set(n.id, n);
          captured.unreadCountCell.set(captured.unread.size);
        }
      }
    })();
    byPrincipal.set(principal, entry);
  }
  return entry;
}

function releaseEntry(store: Notifications, principal: string, entry: Entry): void {
  entry.refCount -= 1;
  if (entry.refCount <= 0) {
    entry.disposed = true;
    try {
      entry.subscription.close();
    } catch {
      // Some subscriptions may throw on double-close; tolerated
      // because we've already flagged disposal.
    }
    const byPrincipal = cache.get(store);
    if (byPrincipal && byPrincipal.get(principal) === entry) {
      byPrincipal.delete(principal);
      if (byPrincipal.size === 0) {
        cache.delete(store);
      }
    }
  }
}

function wrap<T>(
  store: Notifications,
  principal: string,
  entry: Entry,
  cell: Cell<T>,
): NotificationCellHandle<T> {
  entry.refCount += 1;
  let disposed = false;
  const handle: NotificationCellHandle<T> = {
    get: () => cell.get(),
    subscribe: (listener) => cell.subscribe(listener),
    dispose: () => {
      if (disposed) return;
      disposed = true;
      releaseEntry(store, principal, entry);
    },
  };
  Object.defineProperty(handle, "node", {
    value: cell.node,
    enumerable: false,
    writable: false,
    configurable: false,
  });
  return handle;
}

/**
 * Return a `ReadonlyCell<Notification | null>` that reflects the
 * most recent notification delivered to `principal` (directed OR
 * broadcast). Initial value is `null` until the first notification
 * arrives.
 *
 * Behavior:
 *   - Initial value is `null`.
 *   - Every accepted notification (directed at `principal` OR
 *     broadcast) updates the cell.
 *   - Multiple calls for the same (store, principal) share one
 *     subscription and one underlying cell; disposal is ref-counted
 *     per handle.
 *
 * Notifications from other principals are NOT observed — subscribe
 * with a store that fans directed posts across every principal (a
 * wrapping fan-out provider) if a global feed is needed.
 */
export function notificationCell(
  store: Notifications,
  principal: string,
): NotificationCellHandle<Notification | null> {
  const entry = entryFor(store, principal);
  return wrap(store, principal, entry, entry.latestCell);
}

/**
 * Return a `ReadonlyCell<number>` that reflects the count of unread
 * notifications for `principal`. Initial value is the count of
 * pre-existing unread rows the store reports on subscribe; every
 * subsequent unread notification bumps the count.
 *
 * Behavior:
 *   - Initial value is the count of unread rows returned by the
 *     store's one-shot `listNotifications(principal, { onlyUnread:
 *     true })` at subscribe time.
 *   - Every accepted unread notification bumps the count.
 *   - Every accepted notification already marked-read (e.g. a
 *     synthetic replay from cross-tab sync) does NOT bump the count.
 *   - Notifications marked read via `store.markRead` /
 *     `store.markAllRead` are NOT decremented here — the subscribe
 *     stream doesn't currently signal read-state changes. A caller
 *     who needs live-decrementing counts calls `resetUnreadCount(handle)`
 *     after `markRead` / `markAllRead`, or listens on the store's
 *     future post-subscribe read-signal (not shipped in v0.1).
 *
 * Multiple calls for the same (store, principal) share one
 * subscription and one underlying cell; disposal is ref-counted per
 * handle. The `latestCell` from `notificationCell(store, principal)`
 * shares the SAME underlying subscribe, so a page using both cells
 * pays for one store subscribe.
 */
export function unreadCountCell(
  store: Notifications,
  principal: string,
): NotificationCellHandle<number> {
  const entry = entryFor(store, principal);
  return wrap(store, principal, entry, entry.unreadCountCell);
}

/**
 * Reset the cached unread-count for `(store, principal)` by
 * re-listing unread rows from the store. Callers who use
 * `unreadCountCell` alongside `markRead` / `markAllRead` invoke
 * this after those operations so the count reflects the new state
 * (the subscribe stream does not currently signal read-flag
 * transitions on already-delivered notifications).
 *
 * Returns a promise resolved to the new count. Silent no-op when no
 * cell is currently active for the pair (a caller who reset before
 * subscribing sees a resolved 0).
 */
export async function resetUnreadCount(
  store: Notifications,
  principal: string,
): Promise<number> {
  const byPrincipal = cache.get(store);
  const entry = byPrincipal?.get(principal);
  if (!entry || entry.disposed) return 0;
  const listed = await store.listNotifications(principal, {
    onlyUnread: true,
    limit: undefined,
    sinceMs: undefined,
  });
  entry.unread.clear();
  for (const n of listed) entry.unread.set(n.id, n);
  entry.unreadCountCell.set(entry.unread.size);
  return entry.unread.size;
}

/**
 * Test helper — force-drop cached entries for a store. Not exported
 * from the barrel; used by the suite so a `describe` that asserts
 * "first call subscribes to the store" does not race with a leftover
 * cache entry from a previous test.
 *
 * @internal
 */
export function __resetNotificationCellCacheForTests(store: Notifications): void {
  const byPrincipal = cache.get(store);
  if (!byPrincipal) return;
  for (const entry of byPrincipal.values()) {
    entry.disposed = true;
    try {
      entry.subscription.close();
    } catch {
      // Ignored.
    }
  }
  cache.delete(store);
}
