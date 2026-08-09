// Tests for `createInMemoryDocumentStore` — the JS-side counterpart to
// `crates/wasmos-rich-text-doc`'s `DatasetBackedStore`. Every shape
// here mirrors an assertion in the Rust integration tests so the
// two references stay in lockstep behavioural-wise.

import { describe, expect, it } from "vitest";
import {
  createInMemoryDocumentStore,
  MAX_TITLE_BYTES,
  subscribeWithCallbacks,
  toError,
  type Document,
  type InMemoryDocumentStoreOptions,
  type RichTextDocStore,
  type Subscription,
} from "./rich-text-doc.js";

function bytes(...bs: number[]): Uint8Array {
  return new Uint8Array(bs);
}

/** Build a store with a fixed clock + a sequential id source so
 * assertions read plainly. */
function fixedStore(
  opts: Partial<InMemoryDocumentStoreOptions> & { nowMs?: number } = {},
): RichTextDocStore & { setNow(n: number): void } {
  let current = opts.nowMs ?? 1_700_000_000_000;
  let counter = 0;
  const store = createInMemoryDocumentStore({
    now: () => current,
    nextId: () => `doc-${counter++}`,
    updatedBy: opts.updatedBy,
  });
  return Object.assign(store, {
    setNow(n: number) {
      current = n;
    },
  });
}

// ---------------------------------------------------------------------------
// create + list
// ---------------------------------------------------------------------------

describe("create + list", () => {
  it("stores metadata and returns it via createDocument", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("My draft");
    expect(meta.id).toBe("doc-0");
    expect(meta.title).toBe("My draft");
    expect(meta.version).toBe(0n);
    expect(meta.createdAtMs).toBe(1_700_000_000_000n);
    expect(meta.updatedAtMs).toBe(1_700_000_000_000n);
    expect(meta.updatedBy).toBe("");
  });

  it("records updatedBy when set on construction", async () => {
    const store = fixedStore({ updatedBy: "alice" });
    const meta = await store.createDocument("draft");
    expect(meta.updatedBy).toBe("alice");
  });

  it("listDocuments returns ids sorted ASCII-ascending", async () => {
    const store = fixedStore();
    for (const title of ["gamma", "alpha", "beta"]) {
      await store.createDocument(title);
    }
    const list = await store.listDocuments();
    expect(list.map((m) => m.id)).toEqual(["doc-0", "doc-1", "doc-2"]);
  });

  it("listDocuments on an empty store returns an empty array", async () => {
    const store = fixedStore();
    expect(await store.listDocuments()).toEqual([]);
  });
});

// ---------------------------------------------------------------------------
// load + applyPatch round trip
// ---------------------------------------------------------------------------

describe("load + applyPatch", () => {
  it("loads empty bytes for a freshly created document", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const loaded = await store.document(meta.id).load();
    expect(loaded.length).toBe(0);
  });

  it("bumps version by one on the first accepted patch", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const v = await doc.applyPatch(bytes(1, 2, 3));
    expect(v).toBe(1n);
    expect(Array.from(await doc.load())).toEqual([1, 2, 3]);
  });

  it("bumps version by one on each subsequent patch", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    expect(await doc.applyPatch(bytes(1))).toBe(1n);
    expect(await doc.applyPatch(bytes(2))).toBe(2n);
    expect(await doc.applyPatch(bytes(3))).toBe(3n);
    expect(Array.from(await doc.load())).toEqual([3]);
    const cur = await doc.getMetadata();
    expect(cur.version).toBe(3n);
  });

  it("preserves createdAtMs and bumps updatedAtMs across writes", async () => {
    const store = fixedStore({ updatedBy: "bob" });
    const meta = await store.createDocument("draft");
    store.setNow(1_700_000_000_500);
    const doc = store.document(meta.id);
    await doc.applyPatch(bytes(1));
    const updated = await doc.getMetadata();
    expect(updated.createdAtMs).toBe(1_700_000_000_000n);
    expect(updated.updatedAtMs).toBe(1_700_000_000_500n);
    expect(updated.updatedBy).toBe("bob");
  });

  it("copy-on-write — mutating the caller's buffer doesn't corrupt the store", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const buf = bytes(1, 2, 3);
    await doc.applyPatch(buf);
    buf[0] = 99;
    const loaded = await doc.load();
    expect(Array.from(loaded)).toEqual([1, 2, 3]);
  });

  it("accepts number[] patches (WIT wire shape) and reads them back as Uint8Array", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    await doc.applyPatch([9, 8, 7]);
    const loaded = await doc.load();
    expect(loaded).toBeInstanceOf(Uint8Array);
    expect(Array.from(loaded)).toEqual([9, 8, 7]);
  });
});

// ---------------------------------------------------------------------------
// optimistic concurrency
// ---------------------------------------------------------------------------

describe("optimistic concurrency", () => {
  it("succeeds when expectedVersion matches current", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const v = await doc.applyPatch(bytes(1), 0n);
    expect(v).toBe(1n);
  });

  it("throws Conflict when expectedVersion is stale", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    await doc.applyPatch(bytes(1));
    // Current version is now 1n; expectedVersion 0n should conflict.
    await expect(doc.applyPatch(bytes(2), 0n)).rejects.toMatchObject({
      name: "DocumentConflictError",
    });
    // The rejected patch did NOT modify state.
    expect(Array.from(await doc.load())).toEqual([1]);
    expect((await doc.getMetadata()).version).toBe(1n);
  });

  it("undefined expectedVersion is a force update", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    await doc.applyPatch(bytes(1));
    await doc.applyPatch(bytes(2));
    // undefined accepts unconditionally.
    const v = await doc.applyPatch(bytes(3));
    expect(v).toBe(3n);
    expect(Array.from(await doc.load())).toEqual([3]);
  });

  it("after conflict, reconciling with the current version succeeds", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    await doc.applyPatch(bytes(1), 0n);
    await expect(doc.applyPatch(bytes(2), 0n)).rejects.toMatchObject({
      name: "DocumentConflictError",
    });
    const cur = (await doc.getMetadata()).version;
    const v = await doc.applyPatch(bytes(2), cur);
    expect(v).toBe(2n);
  });
});

// ---------------------------------------------------------------------------
// not-found paths
// ---------------------------------------------------------------------------

describe("not-found paths", () => {
  it("getMetadata on missing document throws NotFound", async () => {
    const store = fixedStore();
    await expect(store.document("nope").getMetadata()).rejects.toMatchObject({
      name: "DocumentNotFoundError",
    });
  });

  it("load on missing document throws NotFound", async () => {
    const store = fixedStore();
    await expect(store.document("nope").load()).rejects.toMatchObject({
      name: "DocumentNotFoundError",
    });
  });

  it("applyPatch on missing document throws NotFound", async () => {
    const store = fixedStore();
    await expect(
      store.document("nope").applyPatch(bytes(1)),
    ).rejects.toMatchObject({ name: "DocumentNotFoundError" });
  });

  it("deleteDocument on missing document throws NotFound", async () => {
    const store = fixedStore();
    await expect(store.deleteDocument("nope")).rejects.toMatchObject({
      name: "DocumentNotFoundError",
    });
  });
});

// ---------------------------------------------------------------------------
// delete
// ---------------------------------------------------------------------------

describe("delete", () => {
  it("removes the document from list", async () => {
    const store = fixedStore();
    const a = await store.createDocument("a");
    const b = await store.createDocument("b");
    expect((await store.listDocuments()).length).toBe(2);
    await store.deleteDocument(a.id);
    const list = await store.listDocuments();
    expect(list.map((m) => m.id)).toEqual([b.id]);
  });

  it("closes every open subscription with NotFound", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const sub = doc.subscribe();
    const nextP = sub.next();
    await store.deleteDocument(meta.id);
    await expect(nextP).rejects.toMatchObject({ name: "DocumentNotFoundError" });
  });
});

// ---------------------------------------------------------------------------
// subscribe — delivery
// ---------------------------------------------------------------------------

describe("subscribe", () => {
  it("delivers a patch to a subscriber awaiting next()", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const sub = doc.subscribe();
    const nextP = sub.next();
    await doc.applyPatch(bytes(1, 2, 3));
    const patch = await nextP;
    expect(Array.from(patch)).toEqual([1, 2, 3]);
  });

  it("delivers multiple patches in order", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const sub = doc.subscribe();
    await doc.applyPatch(bytes(1));
    await doc.applyPatch(bytes(2));
    await doc.applyPatch(bytes(3));
    // Patches queued while nobody awaited drain in FIFO order.
    expect(Array.from(await sub.next())).toEqual([1]);
    expect(Array.from(await sub.next())).toEqual([2]);
    expect(Array.from(await sub.next())).toEqual([3]);
  });

  it("fans across multiple open subscriptions to the same document", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc_a = store.document(meta.id);
    const doc_b = store.document(meta.id);
    const sub_a = doc_a.subscribe();
    const sub_b = doc_b.subscribe();
    const nextA = sub_a.next();
    const nextB = sub_b.next();
    await doc_a.applyPatch(bytes(42));
    const a = await nextA;
    const b = await nextB;
    expect(Array.from(a)).toEqual([42]);
    expect(Array.from(b)).toEqual([42]);
  });

  it("copy-on-fan — mutating one subscriber's received buffer doesn't affect the other", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const sub_a = doc.subscribe();
    const sub_b = doc.subscribe();
    const nextA = sub_a.next();
    const nextB = sub_b.next();
    await doc.applyPatch(bytes(1, 2, 3));
    const a = await nextA;
    const b = await nextB;
    a[0] = 99;
    expect(Array.from(b)).toEqual([1, 2, 3]);
  });

  it("subscribing against a different id does not receive that document's patches", async () => {
    const store = fixedStore();
    const doc_a = store.document("doc-preemptive");
    const sub = doc_a.subscribe();
    let received = false;
    const p = sub.next().then(() => {
      received = true;
    });
    // Create a DIFFERENT document (sequential id source mints doc-0)
    // and patch it — the subscriber above should NOT receive.
    const meta = await store.createDocument("late");
    await store.document(meta.id).applyPatch(bytes(1));
    await new Promise((r) => setTimeout(r, 30));
    expect(received).toBe(false);
    // Cleanup: close the subscription so the pending promise
    // rejects and doesn't leak.
    sub.close();
    await expect(p).rejects.toBeDefined();
  });

  it("close is idempotent — calling twice is a no-op", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const sub = doc.subscribe();
    sub.close();
    sub.close();
    await expect(sub.next()).rejects.toBeDefined();
  });

  it("subscribe on the WIT-shape resource survives past the Document handle dropping", async () => {
    // The store's internal channel is not tied to the Document
    // JS handle — subscribe once, then discard the handle; the
    // subscription still delivers.
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    let sub: Subscription;
    {
      const doc = store.document(meta.id);
      sub = doc.subscribe();
      // `doc` goes out of scope after this block.
    }
    const nextP = sub!.next();
    await store.document(meta.id).applyPatch(bytes(7));
    expect(Array.from(await nextP)).toEqual([7]);
  });
});

// ---------------------------------------------------------------------------
// title validation
// ---------------------------------------------------------------------------

describe("title validation", () => {
  it("empty title throws InvalidTitle", async () => {
    const store = fixedStore();
    await expect(store.createDocument("")).rejects.toMatchObject({
      name: "DocumentInvalidTitleError",
    });
  });

  it("title at exactly MAX_TITLE_BYTES is accepted", async () => {
    const store = fixedStore();
    const title = "y".repeat(MAX_TITLE_BYTES);
    const meta = await store.createDocument(title);
    expect(meta.title).toBe(title);
  });

  it("title exceeding MAX_TITLE_BYTES throws InvalidTitle", async () => {
    const store = fixedStore();
    const tooLong = "x".repeat(MAX_TITLE_BYTES + 1);
    await expect(store.createDocument(tooLong)).rejects.toMatchObject({
      name: "DocumentInvalidTitleError",
    });
  });

  it("multi-byte UTF-8 title is validated by byte-length, not code-unit length", async () => {
    // 65 emoji (each 4 UTF-8 bytes) = 260 bytes; > 256-byte cap.
    const store = fixedStore();
    const title = "🌱".repeat(65);
    await expect(store.createDocument(title)).rejects.toMatchObject({
      name: "DocumentInvalidTitleError",
    });
  });
});

// ---------------------------------------------------------------------------
// invalid patch
// ---------------------------------------------------------------------------

describe("invalid patch", () => {
  it("empty patch bytes throws InvalidPatch", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    await expect(doc.applyPatch(new Uint8Array())).rejects.toMatchObject({
      name: "DocumentInvalidPatchError",
    });
  });
});

// ---------------------------------------------------------------------------
// concurrent patches
// ---------------------------------------------------------------------------

describe("concurrent patches", () => {
  it("concurrent force patches leave the doc at the last-writer's state", async () => {
    // Both applyPatch calls run in the same microtask queue; the
    // JS event loop serializes them — one wins at version 1, the
    // other at version 2. Final state is deterministic per the
    // await ordering: the second-awaited call is the last writer.
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const [va, vb] = await Promise.all([
      doc.applyPatch(bytes(1)),
      doc.applyPatch(bytes(2)),
    ]);
    expect(new Set([va, vb])).toEqual(new Set([1n, 2n]));
    expect((await doc.getMetadata()).version).toBe(2n);
  });

  it("concurrent CAS patches — one wins, one conflicts", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    const [ra, rb] = await Promise.allSettled([
      doc.applyPatch(bytes(1), 0n),
      doc.applyPatch(bytes(2), 0n),
    ]);
    const settled = [ra, rb];
    const fulfilled = settled.filter((r) => r.status === "fulfilled").length;
    const rejected = settled.filter(
      (r) =>
        r.status === "rejected" && (r.reason as Error).name === "DocumentConflictError",
    ).length;
    expect(fulfilled).toBe(1);
    expect(rejected).toBe(1);
  });
});

// ---------------------------------------------------------------------------
// subscribeWithCallbacks
// ---------------------------------------------------------------------------

describe("subscribeWithCallbacks", () => {
  it("fires onInitial with the eagerly-loaded serialized state", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    await doc.applyPatch(bytes(1, 2, 3));

    const initialSeen: Uint8Array[] = [];
    const sub = subscribeWithCallbacks(
      doc.subscribe(),
      { onInitial: (s) => initialSeen.push(s) },
      doc,
    );
    // Give the pull loop a microtask to fire onInitial.
    await new Promise((r) => setTimeout(r, 5));
    expect(initialSeen.length).toBe(1);
    expect(Array.from(initialSeen[0]!)).toEqual([1, 2, 3]);
    sub.close();
  });

  it("fires onPatch for each accepted patch after onInitial", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);

    const patches: Uint8Array[] = [];
    const sub = subscribeWithCallbacks(doc.subscribe(), {
      onPatch: (p) => patches.push(p),
    });

    await doc.applyPatch(bytes(1));
    await doc.applyPatch(bytes(2));
    await new Promise((r) => setTimeout(r, 5));
    expect(patches.map((p) => Array.from(p))).toEqual([[1], [2]]);
    sub.close();
  });

  it("fires onError on document deletion and closes the subscription", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);

    let errorCaught: unknown;
    const sub = subscribeWithCallbacks(doc.subscribe(), {
      onError: (e) => {
        errorCaught = e;
      },
    });

    await store.deleteDocument(meta.id);
    await new Promise((r) => setTimeout(r, 5));
    expect(errorCaught).toBeDefined();
    expect((errorCaught as Error).name).toBe("DocumentNotFoundError");
    // Subsequent close is a no-op (subscription is already closed).
    sub.close();
  });

  it("caller-initiated close does NOT fire onError", async () => {
    const store = fixedStore();
    const meta = await store.createDocument("draft");
    const doc = store.document(meta.id);
    let errorCaught: unknown;
    const sub = subscribeWithCallbacks(doc.subscribe(), {
      onError: (e) => {
        errorCaught = e;
      },
    });
    sub.close();
    await new Promise((r) => setTimeout(r, 5));
    expect(errorCaught).toBeUndefined();
  });
});

// ---------------------------------------------------------------------------
// toError — every WIT variant maps to a distinctly-named Error
// ---------------------------------------------------------------------------

describe("toError", () => {
  it("names each variant so callers can switch on .name without string-matching", () => {
    expect(toError({ tag: "not-found", val: "d1" }).name).toBe(
      "DocumentNotFoundError",
    );
    expect(toError({ tag: "permission-denied", val: "d1" }).name).toBe(
      "DocumentPermissionDeniedError",
    );
    expect(toError({ tag: "conflict", val: "d1" }).name).toBe(
      "DocumentConflictError",
    );
    expect(toError({ tag: "invalid-patch", val: "bad shape" }).name).toBe(
      "DocumentInvalidPatchError",
    );
    expect(toError({ tag: "invalid-title", val: "empty" }).name).toBe(
      "DocumentInvalidTitleError",
    );
    expect(toError({ tag: "internal", val: "boom" }).name).toBe(
      "DocumentInternalError",
    );
  });
});
