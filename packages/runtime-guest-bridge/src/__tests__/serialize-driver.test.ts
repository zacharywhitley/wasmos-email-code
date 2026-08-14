import { describe, expect, it } from "vitest";
import type { RuntimeGuestDriver } from "../driver-types.js";
import { serializeDriverCallExport } from "../serialize-driver.js";

/**
 * Fresh sync-shaped driver stub — the raw `callExport` records every
 * invocation and returns whatever the caller wires up via `respondWith`.
 * Deliberately minimal: the helper only touches `callExport`, so the
 * other {@link RuntimeGuestDriver} methods are unused stubs.
 */
function makeSyncStub(): RuntimeGuestDriver & {
  calls: Array<{ handle: number; name: string; frame: Uint8Array | ArrayBuffer }>;
  respondWith: (fn: (name: string) => Uint8Array) => void;
} {
  const calls: Array<{
    handle: number;
    name: string;
    frame: Uint8Array | ArrayBuffer;
  }> = [];
  let responder: (name: string) => Uint8Array = () => new Uint8Array(0);
  return {
    calls,
    respondWith(fn) {
      responder = fn;
    },
    registerHostProvider() {
      return 0;
    },
    registerRouter() {},
    parseComponent() {
      return 0;
    },
    instantiateWithImports() {
      return 0;
    },
    callExport(handle, name, frame) {
      calls.push({ handle, name, frame });
      return responder(name);
    },
  };
}

/**
 * Async-shaped driver stub — models the JSPI union
 * (`AnyRuntimeGuestDriver`) whose `callExport` returns
 * `Promise<Uint8Array>`. Each call resolves via a deferred so the test
 * can control interleaving deterministically.
 */
function makeAsyncStub(): {
  driver: { callExport: (h: number, n: string, f: Uint8Array | ArrayBuffer) => Promise<Uint8Array> };
  pending: Array<{
    name: string;
    resolve: (bytes: Uint8Array) => void;
    reject: (err: unknown) => void;
  }>;
  order: string[];
} {
  const pending: Array<{
    name: string;
    resolve: (bytes: Uint8Array) => void;
    reject: (err: unknown) => void;
  }> = [];
  const order: string[] = [];
  return {
    pending,
    order,
    driver: {
      callExport(_handle, name, _frame) {
        order.push(name);
        return new Promise<Uint8Array>((resolve, reject) => {
          pending.push({ name, resolve, reject });
        });
      },
    },
  };
}

describe("serializeDriverCallExport", () => {
  it("is idempotent — a second install on the same driver is a no-op", () => {
    const driver = makeSyncStub();
    const rawFn = driver.callExport;
    serializeDriverCallExport(driver);
    const firstWrap = driver.callExport;
    expect(firstWrap).not.toBe(rawFn);
    // Second install must NOT stack a second wrapper.
    serializeDriverCallExport(driver);
    expect(driver.callExport).toBe(firstWrap);
    // Third install for good measure.
    serializeDriverCallExport(driver);
    expect(driver.callExport).toBe(firstWrap);
  });

  it("serialises concurrent calls in FIFO order with no reentry", async () => {
    const stub = makeAsyncStub();
    serializeDriverCallExport(stub.driver);

    // Fire three calls back-to-back without awaiting — the wrapper must
    // hold them in a single-file queue so only the head-of-line call
    // has actually reached the raw driver at any moment.
    const p1 = stub.driver.callExport(0, "a", new Uint8Array(0));
    const p2 = stub.driver.callExport(0, "b", new Uint8Array(0));
    const p3 = stub.driver.callExport(0, "c", new Uint8Array(0));

    // Flush microtasks so the head-of-line call reaches the raw driver.
    await Promise.resolve();
    expect(stub.order).toEqual(["a"]);
    expect(stub.pending).toHaveLength(1);

    // Resolve call 1 → call 2 should now advance to the raw driver.
    stub.pending[0].resolve(new Uint8Array([1]));
    await expect(p1).resolves.toEqual(new Uint8Array([1]));
    expect(stub.order).toEqual(["a", "b"]);
    expect(stub.pending).toHaveLength(2);

    // Resolve call 2 → call 3 advances.
    stub.pending[1].resolve(new Uint8Array([2]));
    await expect(p2).resolves.toEqual(new Uint8Array([2]));
    expect(stub.order).toEqual(["a", "b", "c"]);

    stub.pending[2].resolve(new Uint8Array([3]));
    await expect(p3).resolves.toEqual(new Uint8Array([3]));
  });

  it("does not poison the chain when a call rejects", async () => {
    const stub = makeAsyncStub();
    serializeDriverCallExport(stub.driver);

    const p1 = stub.driver.callExport(0, "boom", new Uint8Array(0));
    const p2 = stub.driver.callExport(0, "after-boom", new Uint8Array(0));

    await Promise.resolve();
    expect(stub.order).toEqual(["boom"]);

    stub.pending[0].reject(new Error("nope"));
    await expect(p1).rejects.toThrow(/nope/);

    // The next queued call must still advance despite the rejection.
    await Promise.resolve();
    await Promise.resolve();
    expect(stub.order).toEqual(["boom", "after-boom"]);
    stub.pending[1].resolve(new Uint8Array([9]));
    await expect(p2).resolves.toEqual(new Uint8Array([9]));

    // And a call issued after both have settled must not observe a
    // permanently-rejected chain.
    const p3 = stub.driver.callExport(0, "recovered", new Uint8Array(0));
    await Promise.resolve();
    expect(stub.order).toEqual(["boom", "after-boom", "recovered"]);
    stub.pending[2].resolve(new Uint8Array([42]));
    await expect(p3).resolves.toEqual(new Uint8Array([42]));
  });

  it("passes sync Uint8Array returns through unchanged", async () => {
    const driver = makeSyncStub();
    const bytes = new Uint8Array([7, 8, 9]);
    driver.respondWith(() => bytes);
    serializeDriverCallExport(driver);

    const returned = driver.callExport(0, "sync", new Uint8Array(0));
    // The wrapper hoists sync returns through a Promise (the chain
    // always yields one), but the underlying bytes must survive the
    // round-trip byte-for-byte with no copy.
    const resolved = await returned;
    expect(resolved).toBe(bytes);
    expect(driver.calls).toHaveLength(1);
    expect(driver.calls[0].name).toBe("sync");
  });

  it("works with the sync RuntimeGuestDriver shape", async () => {
    // Exercise the sync-branch of the union — accepts a driver whose
    // `callExport` returns `Uint8Array` (no Promise) and still yields a
    // Promise from the wrapper.
    const driver: RuntimeGuestDriver = makeSyncStub();
    serializeDriverCallExport(driver);
    const result = driver.callExport(0, "x", new Uint8Array(0));
    // Wrapped `callExport` widens to `Uint8Array | Promise<Uint8Array>`
    // — awaiting works on either.
    await expect(Promise.resolve(result)).resolves.toBeInstanceOf(Uint8Array);
  });

  it("works with the JSPI-union AnyRuntimeGuestDriver shape", async () => {
    // Exercise the async-branch of the union — a driver whose
    // `callExport` returns `Promise<Uint8Array>`. Structural typing
    // means the helper accepts it without an explicit AnyRuntimeGuestDriver
    // import.
    const stub = makeAsyncStub();
    serializeDriverCallExport(stub.driver);
    const p = stub.driver.callExport(0, "jspi", new Uint8Array(0));
    // Wrapper hops through a microtask before reaching the raw driver;
    // flush before resolving the pending deferred.
    await Promise.resolve();
    stub.pending[0].resolve(new Uint8Array([42]));
    await expect(p).resolves.toEqual(new Uint8Array([42]));
  });

  it("preserves FIFO ordering when calls are issued from staggered microtasks", async () => {
    const stub = makeAsyncStub();
    serializeDriverCallExport(stub.driver);

    const results: string[] = [];
    const p1 = stub.driver.callExport(0, "first", new Uint8Array(0))
      .then((b) => results.push(`first:${b[0]}`));
    // Second caller enqueues after a microtask hop — the queue must
    // still preserve enqueue order, matching the ReentrancyGuard
    // ordering the SDK's callChain enforces.
    await Promise.resolve();
    const p2 = stub.driver.callExport(0, "second", new Uint8Array(0))
      .then((b) => results.push(`second:${b[0]}`));

    stub.pending[0].resolve(new Uint8Array([1]));
    await p1;
    stub.pending[1].resolve(new Uint8Array([2]));
    await p2;

    expect(results).toEqual(["first:1", "second:2"]);
  });
});
