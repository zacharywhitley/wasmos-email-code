// Tests for the reactive adapter — bridges @wasmos/notifications'
// subscribe surface onto @vela/reactive's ReadonlyCell primitive.
// Same ref-count + shared-subscription pattern as
// @vela/auth-reactive/principal-cell, exercised here against the
// in-memory reference notifications store.

import { afterEach, describe, expect, it } from "vitest";
import {
  createInMemoryNotifications,
  type Notifications,
} from "./notifications.js";
import type { PostRequest } from "./types.js";
import {
  __resetNotificationCellCacheForTests,
  notificationCell,
  resetUnreadCount,
  unreadCountCell,
} from "./reactive-adapter.js";

function req(title: string, target: string | undefined): PostRequest {
  return {
    severity: "info",
    title,
    body: undefined,
    source: "dashboard",
    targetPrincipal: target,
    actionUrl: undefined,
  };
}

/** Give the store's subscribe pull loop a microtask to observe the
 * initial listNotifications' resolve + any queued deliveries. */
async function tick(): Promise<void> {
  await new Promise((r) => setTimeout(r, 5));
}

// Track stores used in tests so leftover cache entries don't bleed
// across.
let currentStore: Notifications | undefined;

afterEach(() => {
  if (currentStore) {
    __resetNotificationCellCacheForTests(currentStore);
    currentStore = undefined;
  }
});

describe("notificationCell", () => {
  it("starts null and updates to the latest posted notification", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    const cell = notificationCell(store, "alice");
    expect(cell.get()).toBeNull();
    await store.post(req("first", "alice"));
    await tick();
    expect(cell.get()?.title).toBe("first");
    await store.post(req("second", "alice"));
    await tick();
    expect(cell.get()?.title).toBe("second");
    cell.dispose();
  });

  it("delivers broadcasts to the cell", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    const cell = notificationCell(store, "alice");
    await store.post(req("bc", undefined));
    await tick();
    expect(cell.get()?.title).toBe("bc");
    expect(cell.get()?.targetPrincipal).toBeUndefined();
    cell.dispose();
  });

  it("does not observe another principal's directed post", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    const cell = notificationCell(store, "alice");
    await store.post(req("for-bob", "bob"));
    await tick();
    expect(cell.get()).toBeNull();
    cell.dispose();
  });

  it("subscribe fires on every notification arrival", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    const cell = notificationCell(store, "alice");
    const seen: Array<string | null> = [];
    const unsub = cell.subscribe((v) => seen.push(v?.title ?? null));
    await store.post(req("first", "alice"));
    await tick();
    await store.post(req("second", "alice"));
    await tick();
    expect(seen).toEqual(["first", "second"]);
    unsub();
    cell.dispose();
  });

  it("two handles share ONE underlying subscription", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    const cell1 = notificationCell(store, "alice");
    const cell2 = notificationCell(store, "alice");
    await store.post(req("shared", "alice"));
    await tick();
    expect(cell1.get()?.title).toBe("shared");
    expect(cell2.get()?.title).toBe("shared");
    // Dispose one — the other keeps observing.
    cell1.dispose();
    await store.post(req("still-alive", "alice"));
    await tick();
    expect(cell2.get()?.title).toBe("still-alive");
    cell2.dispose();
  });

  it("last dispose releases the underlying subscription", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    const cell = notificationCell(store, "alice");
    cell.dispose();
    // A fresh handle after full disposal creates a new subscription
    // — but only observes NEW arrivals, not the initially-empty state.
    const cell2 = notificationCell(store, "alice");
    expect(cell2.get()).toBeNull();
    cell2.dispose();
  });

  it("dispose is idempotent", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    const cell = notificationCell(store, "alice");
    cell.dispose();
    cell.dispose();
    // A subsequent get on the disposed handle still returns the
    // last observed value (the cell object is still valid; only
    // the underlying subscribe was released).
    expect(cell.get()).toBeNull();
  });
});

describe("unreadCountCell", () => {
  it("starts at the count of pre-existing unread rows", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    // Pre-seed rows BEFORE subscribing.
    await store.post(req("one", "alice"));
    await store.post(req("two", "alice"));
    await store.post(req("three", "alice"));
    const cell = unreadCountCell(store, "alice");
    await tick();
    expect(cell.get()).toBe(3);
    cell.dispose();
  });

  it("bumps as new unread arrives", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    const cell = unreadCountCell(store, "alice");
    await tick();
    expect(cell.get()).toBe(0);
    await store.post(req("one", "alice"));
    await tick();
    expect(cell.get()).toBe(1);
    await store.post(req("two", "alice"));
    await tick();
    expect(cell.get()).toBe(2);
    cell.dispose();
  });

  it("resetUnreadCount re-reads from the store after markAllRead", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    const cell = unreadCountCell(store, "alice");
    await tick();
    await store.post(req("one", "alice"));
    await store.post(req("two", "alice"));
    await tick();
    expect(cell.get()).toBe(2);
    await store.markAllRead("alice");
    // The subscribe loop doesn't hear about markAllRead — cells
    // stay at 2 until reset.
    expect(cell.get()).toBe(2);
    const after = await resetUnreadCount(store, "alice");
    expect(after).toBe(0);
    expect(cell.get()).toBe(0);
    cell.dispose();
  });

  it("resetUnreadCount is a no-op when no cell is active", async () => {
    const store = createInMemoryNotifications();
    // No cell subscribed — resetUnreadCount should resolve 0
    // silently. Kept out of currentStore so afterEach doesn't try
    // to reset a store with no cache.
    const n = await resetUnreadCount(store, "alice");
    expect(n).toBe(0);
  });

  it("shares the same subscribe with notificationCell", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    // Both cells for the same (store, principal) — should share
    // one subscribe.
    const latest = notificationCell(store, "alice");
    const count = unreadCountCell(store, "alice");
    await store.post(req("shared-once", "alice"));
    await tick();
    expect(latest.get()?.title).toBe("shared-once");
    expect(count.get()).toBe(1);
    // Dispose one — the other keeps observing.
    latest.dispose();
    await store.post(req("still-observed", "alice"));
    await tick();
    expect(count.get()).toBe(2);
    count.dispose();
  });

  it("different principals get separate subscriptions", async () => {
    const store = createInMemoryNotifications();
    currentStore = store;
    const alice = unreadCountCell(store, "alice");
    const bob = unreadCountCell(store, "bob");
    await store.post(req("for-alice", "alice"));
    await tick();
    expect(alice.get()).toBe(1);
    expect(bob.get()).toBe(0);
    await store.post(req("for-bob", "bob"));
    await tick();
    expect(alice.get()).toBe(1);
    expect(bob.get()).toBe(1);
    alice.dispose();
    bob.dispose();
  });
});
