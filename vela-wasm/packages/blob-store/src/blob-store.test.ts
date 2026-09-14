// Tests for `createInMemoryBlobStore` — the JS-side counterpart to
// `crates/wasmos-blob-store`'s `InMemoryBlobStore`. Every shape here
// mirrors an assertion in `crates/wasmos-blob-store/tests/in_memory.rs`
// so the two references stay in lockstep behavioural-wise.

import { describe, expect, it } from "vitest";
import {
  createInMemoryBlobStore,
  MAX_KEY_BYTES,
  toError,
  type BlobStore,
} from "./blob-store.js";

/** Build a store pinned to a caller-supplied fixed clock. */
function fixedStore(nowMs: number, options: { maxBlobSize?: number } = {}): BlobStore {
  let current = nowMs;
  const store = createInMemoryBlobStore({
    now: () => current,
    ...options,
  });
  // Attach a mutable `setNow` so tests can advance the clock
  // between puts to observe `updatedAtMs` bumping without needing
  // a separate helper class.
  (store as BlobStore & { setNow: (n: number) => void }).setNow = (n: number) => {
    current = n;
  };
  return store;
}

function bytes(...bs: number[]): Uint8Array {
  return new Uint8Array(bs);
}

// ---------------------------------------------------------------------------
// put + get — round trip
// ---------------------------------------------------------------------------

describe("put + get round-trip", () => {
  it("stores bytes + metadata and returns them via get", async () => {
    const store = createInMemoryBlobStore({ now: () => 1_700_000_000_000 });
    const meta = await store.put({
      key: "hello",
      bytes: new TextEncoder().encode("world"),
      contentType: "text/plain",
    });
    expect(meta.key).toBe("hello");
    expect(meta.contentType).toBe("text/plain");
    expect(meta.byteLength).toBe(5n);
    expect(meta.createdAtMs).toBe(1_700_000_000_000n);
    expect(meta.updatedAtMs).toBe(1_700_000_000_000n);

    const got = await store.get("hello");
    expect(got.metadata).toEqual(meta);
    expect(new TextDecoder().decode(got.bytes)).toBe("world");
  });

  it("echoes an absent contentType as undefined", async () => {
    const store = createInMemoryBlobStore({ now: () => 42 });
    const meta = await store.put({ key: "k", bytes: bytes(1, 2, 3), contentType: undefined });
    expect(meta.contentType).toBeUndefined();
    const got = await store.head("k");
    expect(got.contentType).toBeUndefined();
  });

  it("stores an empty payload as a legal zero-byte blob", async () => {
    const store = createInMemoryBlobStore();
    const meta = await store.put({ key: "placeholder", bytes: bytes(), contentType: undefined });
    expect(meta.byteLength).toBe(0n);
    const got = await store.get("placeholder");
    expect(got.bytes.length).toBe(0);
  });

  it("accepts number[] bytes (the WIT wire shape) and reads them back as Uint8Array", async () => {
    const store = createInMemoryBlobStore();
    const meta = await store.put({ key: "k", bytes: [1, 2, 3, 4], contentType: undefined });
    expect(meta.byteLength).toBe(4n);
    const got = await store.get("k");
    expect(got.bytes).toBeInstanceOf(Uint8Array);
    expect(Array.from(got.bytes)).toEqual([1, 2, 3, 4]);
  });

  it("copy-on-write — mutating the caller's buffer does not corrupt the store", async () => {
    const store = createInMemoryBlobStore();
    const buf = new Uint8Array([1, 2, 3]);
    await store.put({ key: "k", bytes: buf, contentType: undefined });
    buf[0] = 99;
    const got = await store.get("k");
    expect(Array.from(got.bytes)).toEqual([1, 2, 3]);
  });
});

// ---------------------------------------------------------------------------
// put semantics on overwrite
// ---------------------------------------------------------------------------

describe("put overwrite", () => {
  it("preserves createdAtMs and bumps updatedAtMs across overwrites", async () => {
    const store = fixedStore(1_000) as BlobStore & { setNow: (n: number) => void };
    const first = await store.put({ key: "k", bytes: bytes(1), contentType: undefined });
    expect(first.createdAtMs).toBe(1_000n);
    expect(first.updatedAtMs).toBe(1_000n);

    store.setNow(2_500);
    const second = await store.put({
      key: "k",
      bytes: new TextEncoder().encode("v2-updated"),
      contentType: undefined,
    });
    expect(second.key).toBe("k");
    expect(second.byteLength).toBe(10n);
    // Overwrite path preserved createdAtMs.
    expect(second.createdAtMs).toBe(1_000n);
    // updatedAtMs advanced to the new clock reading.
    expect(second.updatedAtMs).toBe(2_500n);
  });

  it("refreshes contentType on overwrite", async () => {
    const store = createInMemoryBlobStore();
    const first = await store.put({ key: "k", bytes: bytes(1), contentType: "text/plain" });
    expect(first.contentType).toBe("text/plain");
    const second = await store.put({ key: "k", bytes: bytes(1, 2), contentType: "application/json" });
    expect(second.contentType).toBe("application/json");
    const third = await store.put({ key: "k", bytes: bytes(1, 2, 3), contentType: undefined });
    expect(third.contentType).toBeUndefined();
  });
});

// ---------------------------------------------------------------------------
// put-strict — conflict rejection
// ---------------------------------------------------------------------------

describe("putStrict", () => {
  it("succeeds when the key is absent", async () => {
    const store = createInMemoryBlobStore();
    const meta = await store.putStrict({ key: "new", bytes: bytes(1, 2), contentType: undefined });
    expect(meta.key).toBe("new");
    expect(meta.byteLength).toBe(2n);
  });

  it("rejects an existing key with a KeyConflict-named error", async () => {
    const store = createInMemoryBlobStore();
    await store.put({ key: "k", bytes: bytes(1), contentType: undefined });
    await expect(
      store.putStrict({ key: "k", bytes: bytes(2), contentType: undefined }),
    ).rejects.toMatchObject({ name: "BlobStoreKeyConflictError" });
    // The original bytes are untouched — put-strict rejected the
    // conflict before writing.
    const got = await store.get("k");
    expect(Array.from(got.bytes)).toEqual([1]);
  });

  it("succeeds again after the conflicting key is deleted", async () => {
    const store = createInMemoryBlobStore();
    await store.put({ key: "k", bytes: bytes(1), contentType: undefined });
    await store.delete("k");
    const meta = await store.putStrict({ key: "k", bytes: bytes(2, 3), contentType: undefined });
    expect(meta.byteLength).toBe(2n);
  });
});

// ---------------------------------------------------------------------------
// get / head / delete — not-found paths
// ---------------------------------------------------------------------------

describe("not-found paths", () => {
  it("get on missing key throws NotFound", async () => {
    const store = createInMemoryBlobStore();
    await expect(store.get("absent")).rejects.toMatchObject({
      name: "BlobStoreNotFoundError",
    });
  });

  it("head on missing key throws NotFound", async () => {
    const store = createInMemoryBlobStore();
    await expect(store.head("absent")).rejects.toMatchObject({
      name: "BlobStoreNotFoundError",
    });
  });

  it("delete on missing key throws NotFound", async () => {
    const store = createInMemoryBlobStore();
    await expect(store.delete("absent")).rejects.toMatchObject({
      name: "BlobStoreNotFoundError",
    });
  });

  it("double-delete second call throws NotFound", async () => {
    const store = createInMemoryBlobStore();
    await store.put({ key: "k", bytes: bytes(1), contentType: undefined });
    await store.delete("k");
    await expect(store.delete("k")).rejects.toMatchObject({
      name: "BlobStoreNotFoundError",
    });
  });
});

// ---------------------------------------------------------------------------
// head — metadata only, no bytes
// ---------------------------------------------------------------------------

describe("head", () => {
  it("returns metadata carrying key + contentType + byteLength + timestamps", async () => {
    const store = createInMemoryBlobStore({ now: () => 9_000 });
    const payload = new TextEncoder().encode("payload-bytes");
    await store.put({ key: "k", bytes: payload, contentType: "image/png" });
    const meta = await store.head("k");
    expect(meta.key).toBe("k");
    expect(meta.contentType).toBe("image/png");
    expect(meta.byteLength).toBe(BigInt(payload.length));
    expect(meta.createdAtMs).toBe(9_000n);
    expect(meta.updatedAtMs).toBe(9_000n);
  });
});

// ---------------------------------------------------------------------------
// list — no prefix, with prefix, sorted
// ---------------------------------------------------------------------------

describe("list", () => {
  it("returns an empty array for an empty store", async () => {
    const store = createInMemoryBlobStore();
    expect(await store.list()).toEqual([]);
  });

  it("returns every key sorted ASCII-ascending when no prefix is passed", async () => {
    const store = createInMemoryBlobStore();
    await store.put({ key: "zebra", bytes: bytes(1), contentType: undefined });
    await store.put({ key: "apple", bytes: bytes(2), contentType: undefined });
    await store.put({ key: "mango", bytes: bytes(3), contentType: undefined });
    const out = await store.list();
    expect(out.map((m) => m.key)).toEqual(["apple", "mango", "zebra"]);
  });

  it("filters to keys that begin with the caller-supplied prefix", async () => {
    const store = createInMemoryBlobStore();
    await store.put({ key: "user/1/avatar", bytes: bytes(1), contentType: undefined });
    await store.put({ key: "user/2/avatar", bytes: bytes(2), contentType: undefined });
    await store.put({ key: "post/1/hero", bytes: bytes(3), contentType: undefined });
    await store.put({ key: "user/1/settings", bytes: bytes(4), contentType: undefined });
    const out = await store.list("user/1/");
    expect(out.map((m) => m.key)).toEqual(["user/1/avatar", "user/1/settings"]);
  });

  it("returns an empty array when the prefix matches no keys", async () => {
    const store = createInMemoryBlobStore();
    await store.put({ key: "apple", bytes: bytes(1), contentType: undefined });
    await store.put({ key: "banana", bytes: bytes(2), contentType: undefined });
    expect(await store.list("cherry")).toEqual([]);
  });

  it("empty-string prefix matches every key", async () => {
    const store = createInMemoryBlobStore();
    await store.put({ key: "a", bytes: bytes(1), contentType: undefined });
    await store.put({ key: "b", bytes: bytes(2), contentType: undefined });
    expect((await store.list("")).length).toBe(2);
  });
});

// ---------------------------------------------------------------------------
// key validation — empty, too long, NUL
// ---------------------------------------------------------------------------

describe("key validation", () => {
  it("put with empty key throws InvalidKey", async () => {
    const store = createInMemoryBlobStore();
    await expect(
      store.put({ key: "", bytes: bytes(1), contentType: undefined }),
    ).rejects.toMatchObject({ name: "BlobStoreInvalidKeyError" });
  });

  it("put with key exceeding MAX_KEY_BYTES throws InvalidKey", async () => {
    const store = createInMemoryBlobStore();
    const tooLong = "x".repeat(MAX_KEY_BYTES + 1);
    await expect(
      store.put({ key: tooLong, bytes: bytes(1), contentType: undefined }),
    ).rejects.toMatchObject({ name: "BlobStoreInvalidKeyError" });
  });

  it("put with key at exactly MAX_KEY_BYTES is accepted", async () => {
    const store = createInMemoryBlobStore();
    const atLimit = "y".repeat(MAX_KEY_BYTES);
    const meta = await store.put({ key: atLimit, bytes: bytes(1), contentType: undefined });
    expect(meta.byteLength).toBe(1n);
    expect((await store.head(atLimit)).byteLength).toBe(1n);
  });

  it("multi-byte UTF-8 keys are validated by byte-length, not code-unit length", async () => {
    // A key of 258 emoji (each 4 UTF-8 bytes) = 1032 bytes,
    // exceeding the 1024-byte cap even though `.length` is 516
    // (each surrogate pair is 2 UTF-16 code units).
    const store = createInMemoryBlobStore();
    const key = "🌱".repeat(258);
    await expect(
      store.put({ key, bytes: bytes(1), contentType: undefined }),
    ).rejects.toMatchObject({ name: "BlobStoreInvalidKeyError" });
  });

  it("put with a NUL-containing key throws InvalidKey", async () => {
    const store = createInMemoryBlobStore();
    await expect(
      store.put({ key: "bad\0key", bytes: bytes(1), contentType: undefined }),
    ).rejects.toMatchObject({ name: "BlobStoreInvalidKeyError" });
  });
});

// ---------------------------------------------------------------------------
// size cap — StorageFull
// ---------------------------------------------------------------------------

describe("size cap", () => {
  it("put exceeding maxBlobSize throws StorageFull", async () => {
    const store = createInMemoryBlobStore({ maxBlobSize: 4 });
    await expect(
      store.put({ key: "k", bytes: bytes(1, 2, 3, 4, 5), contentType: undefined }),
    ).rejects.toMatchObject({ name: "BlobStoreStorageFullError" });
    // The rejected write did not create a blob.
    expect((await store.list()).length).toBe(0);
  });

  it("put at exactly maxBlobSize is accepted", async () => {
    const store = createInMemoryBlobStore({ maxBlobSize: 5 });
    const meta = await store.put({
      key: "k",
      bytes: bytes(1, 2, 3, 4, 5),
      contentType: undefined,
    });
    expect(meta.byteLength).toBe(5n);
  });

  it("putStrict exceeding maxBlobSize throws StorageFull", async () => {
    const store = createInMemoryBlobStore({ maxBlobSize: 4 });
    await expect(
      store.putStrict({ key: "k", bytes: bytes(1, 2, 3, 4, 5), contentType: undefined }),
    ).rejects.toMatchObject({ name: "BlobStoreStorageFullError" });
  });
});

// ---------------------------------------------------------------------------
// toError — every WIT variant maps to a distinctly-named Error
// ---------------------------------------------------------------------------

describe("toError", () => {
  it("names each variant so callers can switch on .name without string-matching", () => {
    expect(toError({ tag: "not-found", val: "k" }).name).toBe("BlobStoreNotFoundError");
    expect(toError({ tag: "key-conflict", val: "k" }).name).toBe("BlobStoreKeyConflictError");
    expect(toError({ tag: "storage-full" }).name).toBe("BlobStoreStorageFullError");
    expect(toError({ tag: "permission-denied", val: "k" }).name).toBe(
      "BlobStorePermissionDeniedError",
    );
    expect(toError({ tag: "invalid-key", val: "empty" }).name).toBe("BlobStoreInvalidKeyError");
    expect(toError({ tag: "internal", val: "boom" }).name).toBe("BlobStoreInternalError");
  });
});
