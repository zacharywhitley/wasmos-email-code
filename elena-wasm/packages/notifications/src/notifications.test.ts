// Tests for `createInMemoryNotifications` — the JS-side counterpart
// to `crates/wasmos-notifications`'s `InMemoryNotifications`. Every
// shape here mirrors an assertion in the Rust integration tests so
// the two references stay in lockstep behavioural-wise.

import { describe, expect, it } from "vitest";
import {
  __pairedChannelsForTests,
  createInMemoryNotifications,
  DEFAULT_LIST_LIMIT,
  MAX_BODY_BYTES,
  MAX_LIST_LIMIT,
  MAX_TITLE_BYTES,
  toError,
  type InMemoryNotificationsOptions,
  type Notifications,
  type Subscription,
} from "./notifications.js";
import type { PostRequest, Severity } from "./types.js";

/** Build a store with a fixed clock + a sequential id source so
 * assertions read plainly. */
function fixedStore(
  opts: Partial<InMemoryNotificationsOptions> & { nowMs?: number } = {},
): Notifications & { setNow(n: number): void } {
  let current = opts.nowMs ?? 1_700_000_000_000;
  let counter = 0;
  const store = createInMemoryNotifications({
    now: () => current,
    nextId: () => `n${++counter}`,
    channel: opts.channel,
    channelName: opts.channelName,
    enableCrossTab: opts.enableCrossTab,
  });
  return Object.assign(store, {
    setNow(n: number) {
      current = n;
    },
  });
}

function req(
  title: string,
  target: string | undefined,
  severity: Severity = "info",
  source = "dashboard",
): PostRequest {
  return {
    severity,
    title,
    body: undefined,
    source,
    targetPrincipal: target,
    actionUrl: undefined,
  };
}

// ---------------------------------------------------------------------------
// post + list — round trip
// ---------------------------------------------------------------------------

describe("post + list round-trip", () => {
  it("stores a notification and returns it via listNotifications", async () => {
    const store = fixedStore();
    const posted = await store.post(req("hello", "alice"));
    expect(posted.id).toBe("n1");
    expect(posted.title).toBe("hello");
    expect(posted.severity).toBe("info");
    expect(posted.targetPrincipal).toBe("alice");
    expect(posted.createdAtMs).toBe(1_700_000_000_000n);
    expect(posted.read).toBe(false);

    const listed = await store.listNotifications("alice");
    expect(listed).toHaveLength(1);
    expect(listed[0].id).toBe("n1");
    expect(listed[0]).toEqual(posted);
  });

  it("records optional body and actionUrl", async () => {
    const store = fixedStore();
    const posted = await store.post({
      severity: "success",
      title: "published",
      body: "Your article is live at /articles/hello",
      source: "cms",
      targetPrincipal: "bob",
      actionUrl: "/articles/hello",
    });
    expect(posted.body).toBe("Your article is live at /articles/hello");
    expect(posted.actionUrl).toBe("/articles/hello");
    expect(posted.severity).toBe("success");
  });

  it("broadcast is visible to every principal", async () => {
    const store = fixedStore();
    const posted = await store.post(req("system maintenance at 22:00", undefined, "warning", "platform"));
    expect(posted.targetPrincipal).toBeUndefined();

    for (const principal of ["alice", "bob", "carol"]) {
      const listed = await store.listNotifications(principal);
      expect(listed).toHaveLength(1);
      expect(listed[0].id).toBe(posted.id);
    }
  });

  it("directed post is NOT visible to other principals", async () => {
    const store = fixedStore();
    await store.post(req("for-alice", "alice"));
    const bobList = await store.listNotifications("bob");
    expect(bobList).toEqual([]);
  });
});

// ---------------------------------------------------------------------------
// post — validation
// ---------------------------------------------------------------------------

describe("post validation", () => {
  it("rejects an empty title with InvalidPost", async () => {
    const store = fixedStore();
    await expect(store.post(req("", "alice"))).rejects.toMatchObject({
      name: "NotificationInvalidPostError",
    });
  });

  it("rejects an oversize title with InvalidPost", async () => {
    const store = fixedStore();
    const title = "x".repeat(MAX_TITLE_BYTES + 1);
    await expect(store.post(req(title, "alice"))).rejects.toMatchObject({
      name: "NotificationInvalidPostError",
    });
  });

  it("accepts a title at exactly MAX_TITLE_BYTES", async () => {
    const store = fixedStore();
    const title = "y".repeat(MAX_TITLE_BYTES);
    const posted = await store.post(req(title, "alice"));
    expect(posted.title.length).toBe(MAX_TITLE_BYTES);
  });

  it("rejects an oversize body with InvalidPost", async () => {
    const store = fixedStore();
    await expect(
      store.post({
        severity: "info",
        title: "with body",
        body: "z".repeat(MAX_BODY_BYTES + 1),
        source: "dashboard",
        targetPrincipal: "alice",
        actionUrl: undefined,
      }),
    ).rejects.toMatchObject({ name: "NotificationInvalidPostError" });
  });

  it("rejects an empty source with InvalidPost", async () => {
    const store = fixedStore();
    await expect(
      store.post({
        severity: "info",
        title: "t",
        body: undefined,
        source: "",
        targetPrincipal: "alice",
        actionUrl: undefined,
      }),
    ).rejects.toMatchObject({ name: "NotificationInvalidPostError" });
  });

  it("validates title by UTF-8 byte length, not code-unit length", async () => {
    const store = fixedStore();
    // A title of 65 emoji (each 4 UTF-8 bytes) = 260 bytes, exceeds
    // the 256-byte cap even though `.length` is 130.
    const title = "🌱".repeat(65);
    await expect(store.post(req(title, "alice"))).rejects.toMatchObject({
      name: "NotificationInvalidPostError",
    });
  });
});

// ---------------------------------------------------------------------------
// markRead + markAllRead
// ---------------------------------------------------------------------------

describe("markRead / markAllRead", () => {
  it("markRead flips the read flag", async () => {
    const store = fixedStore();
    const posted = await store.post(req("hey", "alice"));
    expect(posted.read).toBe(false);
    await store.markRead(posted.id);
    const listed = await store.listNotifications("alice");
    expect(listed[0].read).toBe(true);
  });

  it("markRead on missing id throws NotFound", async () => {
    const store = fixedStore();
    await expect(store.markRead("missing")).rejects.toMatchObject({
      name: "NotificationNotFoundError",
    });
  });

  it("markRead is idempotent on an already-read notification", async () => {
    const store = fixedStore();
    const posted = await store.post(req("hey", "alice"));
    await store.markRead(posted.id);
    await store.markRead(posted.id);
    const listed = await store.listNotifications("alice");
    expect(listed[0].read).toBe(true);
  });

  it("markAllRead returns the count of newly-marked", async () => {
    const store = fixedStore();
    await store.post(req("one", "alice"));
    store.setNow(1_700_000_000_100);
    await store.post(req("two", "alice"));
    store.setNow(1_700_000_000_200);
    await store.post(req("bc", undefined, "info", "platform"));
    const n = await store.markAllRead("alice");
    expect(n).toBe(3);
    const n2 = await store.markAllRead("alice");
    expect(n2).toBe(0);
  });

  it("markAllRead does not touch other principals' directed rows", async () => {
    const store = fixedStore();
    await store.post(req("for-alice", "alice"));
    await store.post(req("for-bob", "bob"));
    const n = await store.markAllRead("alice");
    expect(n).toBe(1);
    const bob = await store.listNotifications("bob");
    expect(bob[0].read).toBe(false);
  });

  it("markAllRead on a principal with nothing returns 0", async () => {
    const store = fixedStore();
    const n = await store.markAllRead("nobody");
    expect(n).toBe(0);
  });
});

// ---------------------------------------------------------------------------
// listNotifications — filters + limit + ordering + since
// ---------------------------------------------------------------------------

describe("listNotifications", () => {
  it("returns rows sorted by createdAtMs ascending", async () => {
    const store = fixedStore({ nowMs: 1_000 });
    await store.post(req("first", "alice"));
    store.setNow(2_000);
    await store.post(req("second", "alice"));
    store.setNow(3_000);
    await store.post(req("third", "alice"));
    const listed = await store.listNotifications("alice");
    expect(listed.map((n) => n.title)).toEqual(["first", "second", "third"]);
  });

  it("onlyUnread=true filters out read rows", async () => {
    const store = fixedStore();
    const one = await store.post(req("one", "alice"));
    store.setNow(1_700_000_000_100);
    await store.post(req("two", "alice"));
    await store.markRead(one.id);
    const listed = await store.listNotifications("alice", {
      onlyUnread: true,
      limit: undefined,
      sinceMs: undefined,
    });
    expect(listed).toHaveLength(1);
    expect(listed[0].title).toBe("two");
  });

  it("sinceMs filters out older rows", async () => {
    const store = fixedStore({ nowMs: 1_000 });
    await store.post(req("stale", "alice"));
    store.setNow(2_000);
    await store.post(req("kept", "alice"));
    store.setNow(3_000);
    await store.post(req("fresh", "alice"));
    const listed = await store.listNotifications("alice", {
      onlyUnread: false,
      limit: undefined,
      sinceMs: 2_000n,
    });
    expect(listed.map((n) => n.title)).toEqual(["kept", "fresh"]);
  });

  it("limit caps the response size", async () => {
    const store = fixedStore({ nowMs: 1_000 });
    for (let i = 0; i < 10; i += 1) {
      store.setNow(1_000 + i);
      await store.post(req(`n${i}`, "alice"));
    }
    const listed = await store.listNotifications("alice", {
      onlyUnread: false,
      limit: 3,
      sinceMs: undefined,
    });
    expect(listed).toHaveLength(3);
    expect(listed.map((n) => n.title)).toEqual(["n0", "n1", "n2"]);
  });

  it("limit is bounded by MAX_LIST_LIMIT", async () => {
    // Post one row; ask for way more than the hard cap. Response
    // just has the one row (no error), and the hard cap is
    // respected on a filled store — the cap check is a truncation
    // at min(caller, hard cap).
    const store = fixedStore();
    await store.post(req("t", "alice"));
    const listed = await store.listNotifications("alice", {
      onlyUnread: false,
      limit: MAX_LIST_LIMIT + 10_000,
      sinceMs: undefined,
    });
    expect(listed).toHaveLength(1);
  });

  it("limit undefined uses DEFAULT_LIST_LIMIT", async () => {
    // Post more than DEFAULT_LIST_LIMIT + 1; ask with undefined —
    // response is capped at DEFAULT_LIST_LIMIT.
    const store = fixedStore({ nowMs: 1_000 });
    for (let i = 0; i < DEFAULT_LIST_LIMIT + 5; i += 1) {
      store.setNow(1_000 + i);
      await store.post(req(`n${i}`, "alice"));
    }
    const listed = await store.listNotifications("alice");
    expect(listed).toHaveLength(DEFAULT_LIST_LIMIT);
  });

  it("returns union of directed rows and broadcasts", async () => {
    const store = fixedStore({ nowMs: 1_000 });
    await store.post(req("for-alice", "alice"));
    store.setNow(2_000);
    await store.post(req("for-bob", "bob"));
    store.setNow(3_000);
    await store.post(req("broadcast", undefined, "warning", "platform"));
    const alice = await store.listNotifications("alice");
    expect(alice.map((n) => n.title)).toEqual(["for-alice", "broadcast"]);
  });

  it("empty principal still sees broadcasts", async () => {
    const store = fixedStore({ nowMs: 1_000 });
    await store.post(req("bc", undefined, "info", "platform"));
    const listed = await store.listNotifications("nobody-in-particular");
    expect(listed).toHaveLength(1);
    expect(listed[0].title).toBe("bc");
  });
});

// ---------------------------------------------------------------------------
// deleteNotification — idempotence
// ---------------------------------------------------------------------------

describe("deleteNotification", () => {
  it("removes the record", async () => {
    const store = fixedStore();
    const posted = await store.post(req("gone-soon", "alice"));
    await store.deleteNotification(posted.id);
    const listed = await store.listNotifications("alice");
    expect(listed).toEqual([]);
  });

  it("is a success no-op on missing id", async () => {
    const store = fixedStore();
    await store.deleteNotification("never-existed");
    await store.deleteNotification("never-existed");
  });

  it("leaves siblings untouched", async () => {
    const store = fixedStore();
    const one = await store.post(req("one", "alice"));
    store.setNow(1_700_000_000_100);
    const two = await store.post(req("two", "alice"));
    await store.deleteNotification(one.id);
    const listed = await store.listNotifications("alice");
    expect(listed).toHaveLength(1);
    expect(listed[0].id).toBe(two.id);
  });
});

// ---------------------------------------------------------------------------
// subscribe — delivery, close, broadcast, no-cross-principal-leak
// ---------------------------------------------------------------------------

describe("subscribe", () => {
  it("delivers a directed post to the subscribed principal", async () => {
    const store = fixedStore();
    const sub = store.subscribe("alice");
    // Post AFTER subscribing so the queue picks it up.
    void store.post(req("hey-alice", "alice"));
    const n = await sub.next();
    expect(n.title).toBe("hey-alice");
    expect(n.targetPrincipal).toBe("alice");
    sub.close();
  });

  it("delivers a broadcast to the subscribed principal", async () => {
    const store = fixedStore();
    const sub = store.subscribe("alice");
    void store.post(req("system", undefined, "warning", "platform"));
    const n = await sub.next();
    expect(n.title).toBe("system");
    expect(n.targetPrincipal).toBeUndefined();
    sub.close();
  });

  it("does NOT deliver another principal's directed post", async () => {
    const store = fixedStore();
    const sub = store.subscribe("alice");
    await store.post(req("for-bob", "bob"));
    // sub.next() would block; race with a short timer to assert
    // the "not delivered" shape.
    const raced = await Promise.race([
      sub.next().then((_n) => "delivered" as const),
      new Promise<string>((r) => setTimeout(() => r("timeout"), 30)),
    ]);
    expect(raced).toBe("timeout");
    sub.close();
  });

  it("close() rejects subsequent next() with Internal", async () => {
    const store = fixedStore();
    const sub = store.subscribe("alice");
    sub.close();
    await expect(sub.next()).rejects.toMatchObject({
      name: "NotificationInternalError",
    });
  });

  it("close() is idempotent", async () => {
    const store = fixedStore();
    const sub = store.subscribe("alice");
    sub.close();
    sub.close();
    await expect(sub.next()).rejects.toMatchObject({
      name: "NotificationInternalError",
    });
  });

  it("close() while a pending next() is waiting rejects that next()", async () => {
    const store = fixedStore();
    const sub = store.subscribe("alice");
    const pending = sub.next();
    sub.close();
    await expect(pending).rejects.toMatchObject({
      name: "NotificationInternalError",
    });
  });

  it("two subscribers to the same principal both receive every post", async () => {
    const store = fixedStore();
    const sub1 = store.subscribe("alice");
    const sub2 = store.subscribe("alice");
    void store.post(req("dual", "alice"));
    const [n1, n2] = await Promise.all([sub1.next(), sub2.next()]);
    expect(n1.title).toBe("dual");
    expect(n2.title).toBe("dual");
    sub1.close();
    sub2.close();
  });

  it("delivers copies (mutating one delivered notification does not leak)", async () => {
    const store = fixedStore();
    const sub1 = store.subscribe("alice");
    const sub2 = store.subscribe("alice");
    void store.post(req("dual", "alice"));
    const n1 = await sub1.next();
    const n2 = await sub2.next();
    // Mutate one; the other stays intact.
    (n1 as unknown as { title: string }).title = "MUTATED";
    expect(n2.title).toBe("dual");
    sub1.close();
    sub2.close();
  });

  it("supports Symbol.asyncDispose", async () => {
    const store = fixedStore();
    const sub = store.subscribe("alice");
    const disposer = sub[Symbol.asyncDispose];
    expect(typeof disposer).toBe("function");
    if (disposer) {
      await disposer.call(sub);
    }
    await expect(sub.next()).rejects.toMatchObject({
      name: "NotificationInternalError",
    });
  });
});

// ---------------------------------------------------------------------------
// toError — every WIT variant maps to a distinctly-named Error
// ---------------------------------------------------------------------------

describe("toError", () => {
  it("names each variant so callers can switch on .name without string-matching", () => {
    expect(toError({ tag: "not-found", val: "n1" }).name).toBe("NotificationNotFoundError");
    expect(toError({ tag: "permission-denied", val: "n1" }).name).toBe(
      "NotificationPermissionDeniedError",
    );
    expect(toError({ tag: "invalid-post", val: "empty title" }).name).toBe(
      "NotificationInvalidPostError",
    );
    expect(toError({ tag: "internal", val: "boom" }).name).toBe(
      "NotificationInternalError",
    );
  });
});

// ---------------------------------------------------------------------------
// Cross-tab fan — paired BroadcastChannel mocks simulate two tabs
// ---------------------------------------------------------------------------

describe("cross-tab fan via paired BroadcastChannel", () => {
  it("post in tab A appears in tab B's listNotifications", async () => {
    const [chA, chB] = __pairedChannelsForTests();
    const tabA = fixedStore({ channel: chA });
    const tabB = fixedStore({ channel: chB, nowMs: 2_700_000_000_000 });
    await tabA.post(req("from-a", "alice"));
    // Give the queued microtask a turn to deliver.
    await new Promise((r) => setTimeout(r, 5));
    const listedB = await tabB.listNotifications("alice");
    expect(listedB).toHaveLength(1);
    expect(listedB[0].title).toBe("from-a");
  });

  it("post in tab A fires tab B's subscribe stream", async () => {
    const [chA, chB] = __pairedChannelsForTests();
    const tabA = fixedStore({ channel: chA });
    const tabB = fixedStore({ channel: chB });
    const sub = tabB.subscribe("alice");
    void tabA.post(req("cross-tab", "alice"));
    const n = await sub.next();
    expect(n.title).toBe("cross-tab");
    sub.close();
  });

  it("originId guard prevents self-echo", async () => {
    // A single store wired to a fake channel whose peer just echoes
    // back the same payload would loop infinitely without the guard.
    // Since paired mocks only deliver to peer listeners (not self),
    // this assertion is that no duplicate row appears on the poster.
    const [chA, chB] = __pairedChannelsForTests();
    const tabA = fixedStore({ channel: chA });
    const tabB = fixedStore({ channel: chB });
    await tabA.post(req("noecho", "alice"));
    await new Promise((r) => setTimeout(r, 5));
    // Tab A should have exactly one — its own post, no echo from B.
    const listedA = await tabA.listNotifications("alice");
    expect(listedA).toHaveLength(1);
    // Tab B should see the same single post.
    const listedB = await tabB.listNotifications("alice");
    expect(listedB).toHaveLength(1);
  });

  it("markRead in tab A propagates to tab B's stored row", async () => {
    const [chA, chB] = __pairedChannelsForTests();
    const tabA = fixedStore({ channel: chA });
    const tabB = fixedStore({ channel: chB });
    const posted = await tabA.post(req("mark-me", "alice"));
    await new Promise((r) => setTimeout(r, 5));
    await tabA.markRead(posted.id);
    await new Promise((r) => setTimeout(r, 5));
    const listedB = await tabB.listNotifications("alice");
    expect(listedB[0].read).toBe(true);
  });

  it("delete in tab A propagates to tab B", async () => {
    const [chA, chB] = __pairedChannelsForTests();
    const tabA = fixedStore({ channel: chA });
    const tabB = fixedStore({ channel: chB });
    const posted = await tabA.post(req("delete-me", "alice"));
    await new Promise((r) => setTimeout(r, 5));
    await tabA.deleteNotification(posted.id);
    await new Promise((r) => setTimeout(r, 5));
    const listedB = await tabB.listNotifications("alice");
    expect(listedB).toEqual([]);
  });
});
