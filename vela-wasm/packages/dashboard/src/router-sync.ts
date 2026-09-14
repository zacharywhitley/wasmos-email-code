// @vela/dashboard — URL ↔ dashboard-state sync.
//
// Opt-in: pass a `@vela/router` `Router` to `installRouterSync(handle,
// router)` and the runtime bidirectionally syncs filter cells with
// query-string params. No implicit browser history mutation — a
// caller who does NOT install this module gets zero interaction
// with the URL.
//
// Wire shape:
//
//   filter `time-range` = "last-7d"  <->  ?time-range=last-7d
//   filter `region`     = "emea"     <->  ?region=emea
//
// Debouncing: writes are coalesced through a microtask + a small
// timeout so a burst of `setFilter` calls produces ONE
// `router.navigate({ replace: true, ... })` per cycle. Prevents
// history spam when a caller flips multiple filters in one animation
// frame (a common "apply preset" pattern).
//
// Selection edges are NOT synced through the URL by default — the
// selection payload is opaque (a `Selection` relation carrying rows;
// serialising rows into a query string doesn't have a canonical
// shape). A caller who wants selection persistence writes a bespoke
// serialiser + calls `handle.publishSelection` on hydrate.

import type { Router } from "@vela/router";
import type { DashboardHandle } from "./types.js";

export interface RouterSyncOptions {
  /**
   * How long (in ms) to defer the URL write after a filter cell
   * flips. Defaults to 0 — writes coalesce to a microtask; a longer
   * timeout gives even bursty flips a chance to settle. Set to a
   * larger value if the caller's UI fires many `setFilter` calls in
   * rapid succession (drag-based sliders, etc).
   */
  debounceMs?: number;
  /**
   * Which filter names to sync. Defaults to every filter in the
   * compiled manifest. A caller who wants some filters to stay off
   * the URL (private state) passes an explicit allowlist.
   */
  filters?: ReadonlyArray<string>;
  /**
   * The prefix applied to each filter's query-string key. Defaults
   * to no prefix — filter `time-range` becomes query key
   * `time-range`. A caller with a busy query string uses a prefix
   * (e.g. `"f_"`) to namespace their filters.
   */
  keyPrefix?: string;
}

export interface RouterSyncHandle {
  /** Tear down the sync. Cancels any pending debounced write,
   * removes the router + cell subscriptions. Idempotent. */
  dispose(): void;
}

/**
 * Install bidirectional URL sync between the router's current route
 * and the dashboard's filter cells. Returns a `RouterSyncHandle`
 * whose `dispose()` tears the sync down.
 *
 * On install:
 *
 *   1. Read the current URL's query params and, for every synced
 *      filter present in the query, write it into the corresponding
 *      filter cell (via `handle.setFilter`) — the URL wins on hydrate.
 *   2. Subscribe to each synced filter cell. On any change, schedule
 *      a debounced URL write.
 *   3. Subscribe to the router's `currentRoute` cell. On any change
 *      (browser back/forward, external navigate), re-apply step 1 —
 *      the URL is authoritative during navigation.
 */
export function installRouterSync(
  handle: DashboardHandle,
  router: Router,
  options: RouterSyncOptions = {},
): RouterSyncHandle {
  const debounceMs = options.debounceMs ?? 0;
  const keyPrefix = options.keyPrefix ?? "";
  const filterNames = options.filters
    ? Array.from(options.filters)
    : handle.compiled.filters.map((f) => f.name);
  // Guard against typos — a filter name that isn't in the manifest
  // would throw at `handle.filterCell` anyway, but a fail-fast at
  // install time gives a better error site.
  for (const name of filterNames) {
    // filterCell throws if unknown; propagate synchronously.
    handle.filterCell(name);
  }

  const cellUnsubs: Array<() => void> = [];
  let disposed = false;

  let scheduledTimeout: ReturnType<typeof setTimeout> | null = null;
  let scheduledMicrotask = false;
  /**
   * Set while we are APPLYING the URL onto filter cells — a filter
   * change triggered by that application should not enqueue another
   * URL write (which would be a no-op but would nevertheless produce
   * a redundant `navigate({ replace: true })`).
   */
  let applyingFromUrl = false;

  function currentUrlWithFilters(): string {
    // Compose a fresh URL from the current route's path + the
    // dashboard's current filter values. We deliberately keep query
    // keys OUTSIDE our filter set intact — a caller may be layering
    // their own query state (?debug=1, ?tab=activity) around the
    // dashboard.
    const currentRoute = router.currentRoute();
    const routeMatch = currentRoute.get();
    currentRoute.dispose();
    const currentUrl = routeMatch?.url ?? "/";
    const qIdx = currentUrl.indexOf("?");
    const path = qIdx === -1 ? currentUrl : currentUrl.slice(0, qIdx);
    const searchStr = qIdx === -1 ? "" : currentUrl.slice(qIdx + 1);
    // Parse the existing search into a Map, then overwrite our
    // filter keys. Ordering: we sort the final query for
    // determinism (share-a-link stability).
    const existing = new Map<string, string>();
    if (searchStr.length > 0) {
      for (const pair of searchStr.split("&")) {
        if (pair.length === 0) continue;
        const eq = pair.indexOf("=");
        if (eq === -1) {
          existing.set(safeDecode(pair), "");
        } else {
          existing.set(safeDecode(pair.slice(0, eq)), safeDecode(pair.slice(eq + 1)));
        }
      }
    }
    for (const name of filterNames) {
      const key = keyPrefix + name;
      const val = handle.filterCell(name).get();
      existing.set(key, val);
    }
    const keys = Array.from(existing.keys()).sort();
    if (keys.length === 0) return path;
    const parts: string[] = [];
    for (const k of keys) {
      parts.push(`${safeEncode(k)}=${safeEncode(existing.get(k)!)}`);
    }
    return `${path}?${parts.join("&")}`;
  }

  function flushWrite(): void {
    scheduledTimeout = null;
    scheduledMicrotask = false;
    if (disposed) return;
    const nextUrl = currentUrlWithFilters();
    void router.navigate(nextUrl, { replace: true });
  }

  function scheduleWrite(): void {
    if (disposed) return;
    if (applyingFromUrl) return;
    if (debounceMs > 0) {
      if (scheduledTimeout !== null) return;
      scheduledTimeout = setTimeout(flushWrite, debounceMs);
      return;
    }
    if (scheduledMicrotask) return;
    scheduledMicrotask = true;
    queueMicrotask(() => {
      if (scheduledMicrotask) flushWrite();
    });
  }

  function applyUrlToFilters(): void {
    const currentRoute = router.currentRoute();
    const match = currentRoute.get();
    currentRoute.dispose();
    if (!match) return;
    applyingFromUrl = true;
    try {
      for (const name of filterNames) {
        const key = keyPrefix + name;
        const val = match.query[key];
        if (val === undefined) continue;
        handle.setFilter(name, val);
      }
    } finally {
      applyingFromUrl = false;
    }
  }

  // 1. Hydrate from URL.
  applyUrlToFilters();

  // 2. Subscribe to every synced filter — cell change → URL write.
  for (const name of filterNames) {
    const cell = handle.filterCell(name);
    const unsub = cell.subscribe(() => {
      scheduleWrite();
    });
    cellUnsubs.push(unsub);
  }

  // 3. Subscribe to route changes — URL change → filter cell write.
  const routeHandle = router.currentRoute();
  const routeUnsub = routeHandle.subscribe(() => {
    applyUrlToFilters();
  });

  return {
    dispose(): void {
      if (disposed) return;
      disposed = true;
      for (const u of cellUnsubs) {
        try {
          u();
        } catch {
          // ignore — dispose is best-effort
        }
      }
      routeUnsub();
      routeHandle.dispose();
      if (scheduledTimeout !== null) {
        clearTimeout(scheduledTimeout);
        scheduledTimeout = null;
      }
      scheduledMicrotask = false;
    },
  };
}

// --- inline URL encode helpers ------------------------------------
// Kept local rather than re-exporting from `@vela/router/parse` so
// the router sync module stays framework-neutral (the router is an
// OPTIONAL peer dep and this module already imports the Router type;
// duplicating a two-line helper is cheaper than pulling another
// subpath).

function safeEncode(s: string): string {
  try {
    return encodeURIComponent(s);
  } catch {
    return s;
  }
}

function safeDecode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}
