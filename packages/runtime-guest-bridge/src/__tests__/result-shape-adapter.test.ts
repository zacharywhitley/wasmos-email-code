import { describe, expect, it, vi } from "vitest";
import type { Polyfill } from "@tegmentum/wasi-polyfill/wasip2";
import {
  buildWasiImpls,
  RESULT_SHAPE_ADAPTERS,
  wrapResultReturningFn,
} from "../index.js";

// Type-cheat identical to wasi-provider.test.ts — the polyfill's
// public surface is large and only `getImports` is exercised here.
type MinimalPolyfill = Pick<Polyfill, "getImports">;
function stubPolyfill(impl: MinimalPolyfill["getImports"]): Polyfill {
  return { getImports: impl } as unknown as Polyfill;
}

describe("wrapResultReturningFn", () => {
  describe("sync fns", () => {
    it("folds a bare return into { tag: 'ok', val }", () => {
      const wrapped = wrapResultReturningFn(
        (a: unknown, b: unknown) => (a as number) + (b as number),
        "stream-error",
      );
      expect(wrapped(2, 3)).toEqual({ tag: "ok", val: 5 });
    });

    it("folds an undefined return into { tag: 'ok', val: undefined } for result<_,E>", () => {
      const wrapped = wrapResultReturningFn(() => undefined, "stream-error");
      // This is the exact case that traps a wasip2 output-stream.write
      // when the polyfill's success path returns undefined and the
      // emitter dereferences .tag/.val on it — the reason this seam
      // exists at all.
      expect(wrapped()).toEqual({ tag: "ok", val: undefined });
    });

    it("recovers a bare-number throw as { tag: 'last-operation-failed', val } for stream-error", () => {
      const wrapped = wrapResultReturningFn(() => {
        throw 7;
      }, "stream-error");
      expect(wrapped()).toEqual({
        tag: "err",
        val: { tag: "last-operation-failed", val: 7 },
      });
    });

    it("passes through a { tag: 'closed' } throw unchanged for stream-error", () => {
      const wrapped = wrapResultReturningFn(() => {
        throw { tag: "closed" };
      }, "stream-error");
      expect(wrapped()).toEqual({
        tag: "err",
        val: { tag: "closed" },
      });
    });

    it("passes through a pre-shaped { tag: 'last-operation-failed', val } throw", () => {
      const wrapped = wrapResultReturningFn(() => {
        throw { tag: "last-operation-failed", val: 42 };
      }, "stream-error");
      expect(wrapped()).toEqual({
        tag: "err",
        val: { tag: "last-operation-failed", val: 42 },
      });
    });

    it("coerces a signed-looking number thrown as an error handle back to u32", () => {
      const wrapped = wrapResultReturningFn(() => {
        throw -1; // polyfill error handle allocated as u32; a signed
        // roundtrip through Number could surface as -1 — normalize.
      }, "stream-error");
      expect(wrapped()).toEqual({
        tag: "err",
        val: { tag: "last-operation-failed", val: 0xffff_ffff },
      });
    });

    it("re-throws Error instances (programmer bugs — do NOT mask)", () => {
      // The polyfill throws `new Error("Invalid input stream handle: ...")`
      // on precondition failures; masking those as a WIT error variant
      // would swallow the diagnostic. Let them propagate up the router
      // → dispatcher → trap chain where the guest can surface them.
      const boom = new Error("Invalid input stream handle: 99");
      const wrapped = wrapResultReturningFn(() => {
        throw boom;
      }, "stream-error");
      expect(() => wrapped()).toThrow(boom);
    });
  });

  describe("async fns", () => {
    it("folds a resolved Promise value into { tag: 'ok', val }", async () => {
      const wrapped = wrapResultReturningFn(
        () => Promise.resolve(11n),
        "stream-error",
      );
      await expect(wrapped()).resolves.toEqual({ tag: "ok", val: 11n });
    });

    it("folds an async undefined success (blocking-write-and-flush shape) into { tag: 'ok', val: undefined }", async () => {
      // The exact ng2-diagnosed shape: async fn resolves to undefined
      // on success — wraps into the emitter's expected {tag,val}.
      const wrapped = wrapResultReturningFn(
        async () => undefined,
        "stream-error",
      );
      await expect(wrapped()).resolves.toEqual({
        tag: "ok",
        val: undefined,
      });
    });

    it("folds a rejected Promise with a bare handle into { tag: 'err', val: { tag: 'last-operation-failed' } }", async () => {
      const wrapped = wrapResultReturningFn(
        () => Promise.reject(5),
        "stream-error",
      );
      await expect(wrapped()).resolves.toEqual({
        tag: "err",
        val: { tag: "last-operation-failed", val: 5 },
      });
    });

    it("re-throws a Promise rejected with an Error instance (programmer bug)", async () => {
      const boom = new Error("Invalid handle");
      const wrapped = wrapResultReturningFn(
        () => Promise.reject(boom),
        "stream-error",
      );
      // Since the recovery step throws synchronously inside the async
      // continuation, the returned Promise rejects with the same Error.
      await expect(wrapped()).rejects.toBe(boom);
    });
  });

  describe("this binding", () => {
    it("preserves the receiver so class methods still see their instance", () => {
      class Fake {
        counter = 41;
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        readIt(this: Fake, ..._args: any[]): number {
          return this.counter;
        }
      }
      const inst = new Fake();
      const wrapped = wrapResultReturningFn(
        inst.readIt.bind(inst),
        "stream-error",
      );
      expect(wrapped()).toEqual({ tag: "ok", val: 41 });
    });
  });
});

describe("RESULT_SHAPE_ADAPTERS integration via buildWasiImpls", () => {
  it("wraps every wasi:io/streams entry the map declares, at any 0.2.x tag", async () => {
    // Simulate a stubbed polyfill impl that mirrors the throws-on-error
    // convention the real wasi-polyfill io-streams plugin uses. We're
    // not smoke-testing the actual polyfill; the goal is to prove
    // buildWasiImpls consults RESULT_SHAPE_ADAPTERS and hands the
    // routed fns a wrapped shape at both 0.2.6 and 0.2.9.
    const polyfill = stubPolyfill(async (ifaces) => {
      const imports: Record<string, Record<string, unknown>> = {};
      for (const iface of ifaces) {
        const key = `${iface.package}/${iface.name}@${iface.version}`;
        imports[key] = {
          "[method]output-stream.blocking-write-and-flush":
            // Async success returning undefined — the exact shape that
            // trips the memfull "0 values" trap without the wrap.
            async (_handle: number, _bytes: Uint8Array) => undefined,
          "[method]output-stream.write": (_handle: number, _bytes: Uint8Array) => {
            // Sync throw of a raw error handle — the polyfill's
            // `throw result.val` shape after tag strip.
            throw 3;
          },
          "[method]input-stream.read": () => {
            // Sync throw of {tag:"closed"} — polyfill's closed-stream shape.
            throw { tag: "closed" };
          },
          "[method]input-stream.subscribe": (h: number) => h, // own<pollable> — MUST NOT be wrapped
          "[resource-drop]input-stream": (_h: number) => undefined,
        };
      }
      return { imports, loaded: ifaces, missing: [], denied: [] };
    });

    for (const iface of [
      "wasi:io/streams@0.2.6",
      "wasi:io/streams@0.2.9",
    ]) {
      const { impls } = await buildWasiImpls(polyfill, [iface]);
      const routed = impls[iface]!;

      // Async success → { tag: "ok", val: undefined }
      const bwaf = routed["[method]output-stream.blocking-write-and-flush"]!;
      await expect(bwaf(1, new Uint8Array([0x61]))).resolves.toEqual({
        tag: "ok",
        val: undefined,
      });

      // Sync throw of a bare handle → { tag: "err", val: last-op-failed }
      const write = routed["[method]output-stream.write"]!;
      expect(write(1, new Uint8Array([0x62]))).toEqual({
        tag: "err",
        val: { tag: "last-operation-failed", val: 3 },
      });

      // Sync throw of {tag:"closed"} → passed through
      const read = routed["[method]input-stream.read"]!;
      expect(read(1, 32n)).toEqual({
        tag: "err",
        val: { tag: "closed" },
      });

      // subscribe MUST NOT be wrapped — the router expects a raw handle.
      const subscribe = routed["[method]input-stream.subscribe"]!;
      expect(subscribe(7)).toBe(7);
    }
  });

  it("leaves wasi:filesystem/types alone — the plugin already returns tagged results", async () => {
    // The polyfill filesystem plugin returns { tag: "ok" | "err", val }
    // directly via the internal ok()/err() helpers. Double-wrapping
    // would give the emitter `{tag:"ok", val: {tag:"ok", val: T}}` and
    // corrupt the frame — verify the bridge does NOT touch these.
    const already = { tag: "ok", val: 42n } as const;
    const polyfill = stubPolyfill(async (ifaces) => {
      const imports: Record<string, Record<string, unknown>> = {};
      for (const iface of ifaces) {
        const key = `${iface.package}/${iface.name}@${iface.version}`;
        imports[key] = {
          "[method]descriptor.get-flags": (_h: number) => already,
        };
      }
      return { imports, loaded: ifaces, missing: [], denied: [] };
    });
    const { impls } = await buildWasiImpls(polyfill, [
      "wasi:filesystem/types@0.2.6",
    ]);
    const getFlags = impls["wasi:filesystem/types@0.2.6"]![
      "[method]descriptor.get-flags"
    ]!;
    // Reference-equality: not just deep-equal, but the actual polyfill
    // return, unwrapped. Proves the bridge passed it through untouched.
    expect(getFlags(1)).toBe(already);
  });

  it("declares only stream-error mappings today — a canary for future additions", () => {
    // If someone adds another interface to RESULT_SHAPE_ADAPTERS, this
    // assertion breaks and forces a matching test for that interface.
    expect(Object.keys(RESULT_SHAPE_ADAPTERS)).toEqual(["wasi:io/streams"]);
  });

  it("excludes own<T>-returning input-stream.subscribe / output-stream.subscribe from the map", () => {
    // Defensive: if a future edit adds subscribe here by copy-paste
    // mistake, the emitter would try to decode `{tag,val}` as own<>
    // and reject. Assert explicit absence.
    const streams = RESULT_SHAPE_ADAPTERS["wasi:io/streams"]!;
    expect(streams["[method]input-stream.subscribe"]).toBeUndefined();
    expect(streams["[method]output-stream.subscribe"]).toBeUndefined();
  });

  it("wraps calls in a fresh function (does not mutate the polyfill's own fn identity)", async () => {
    const raw = vi.fn(() => 9n);
    const polyfill = stubPolyfill(async (ifaces) => {
      const imports: Record<string, Record<string, unknown>> = {};
      for (const iface of ifaces) {
        const key = `${iface.package}/${iface.name}@${iface.version}`;
        imports[key] = { "[method]output-stream.check-write": raw };
      }
      return { imports, loaded: ifaces, missing: [], denied: [] };
    });
    const { impls } = await buildWasiImpls(polyfill, [
      "wasi:io/streams@0.2.6",
    ]);
    const wrapped = impls["wasi:io/streams@0.2.6"]![
      "[method]output-stream.check-write"
    ]!;
    expect(wrapped).not.toBe(raw); // wrap allocated, not aliased
    expect(wrapped(1)).toEqual({ tag: "ok", val: 9n });
    expect(raw).toHaveBeenCalledTimes(1);
  });
});
