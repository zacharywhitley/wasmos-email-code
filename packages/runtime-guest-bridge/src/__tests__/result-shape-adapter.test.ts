import { describe, expect, it, vi } from "vitest";
import type { Polyfill } from "@tegmentum/wasi-polyfill/wasip2";
import {
  buildWasiImpls,
  pickWrapShape,
  RESULT_ADAPTED_INTERFACES,
  RESULT_SHAPE_ADAPTERS,
  SHOULD_NOT_WRAP,
  wrapResultReturningFn,
} from "../index.js";

// Type-cheat identical to wasi-provider.test.ts — the polyfill's
// public surface is large and only `getImports` is exercised here.
type MinimalPolyfill = Pick<Polyfill, "getImports">;
function stubPolyfill(impl: MinimalPolyfill["getImports"]): Polyfill {
  return { getImports: impl } as unknown as Polyfill;
}

describe("wrapResultReturningFn — structural detection (FU-4)", () => {
  describe("sync fns", () => {
    it("folds a bare return into { tag: 'ok', val }", () => {
      const wrapped = wrapResultReturningFn(
        (a: unknown, b: unknown) => (a as number) + (b as number),
        "stream-error",
      );
      expect(wrapped(2, 3)).toEqual({ tag: "ok", val: 5 });
    });

    it("folds a bare string return into { tag: 'ok', val: <string> }", () => {
      // Non-object primitive path: string, number, boolean all take
      // the same branch through `isAlreadyShaped` (typeof !== 'object').
      const wrapped = wrapResultReturningFn(() => "hello", "stream-error");
      expect(wrapped()).toEqual({ tag: "ok", val: "hello" });
    });

    it("folds an undefined return into { tag: 'ok', val: undefined } for result<_,E>", () => {
      const wrapped = wrapResultReturningFn(() => undefined, "stream-error");
      // This is the exact case that traps a wasip2 output-stream.write
      // when the polyfill's success path returns undefined and the
      // emitter dereferences .tag/.val on it — the reason this seam
      // exists at all.
      expect(wrapped()).toEqual({ tag: "ok", val: undefined });
    });

    it("wraps a returned Uint8Array as { tag: 'ok', val: <Uint8Array> } (structural bare-object path)", () => {
      // Typed arrays are objects but don't match the tag+val shape —
      // they take the wrap-into-ok branch.
      const buf = new Uint8Array([1, 2, 3]);
      const wrapped = wrapResultReturningFn(() => buf, "stream-error");
      const out = wrapped() as { tag: string; val: Uint8Array };
      expect(out.tag).toBe("ok");
      expect(out.val).toBe(buf);
    });

    it("passes through an already-shaped { tag: 'ok', val } return unchanged (same identity)", () => {
      // Structural pass-through — protects against double-wrapping
      // when an adapted-interface fn happens to already return the
      // emitter-expected shape (e.g. a plugin that uses the ok()
      // helper internally).
      const already = { tag: "ok", val: 42n };
      const wrapped = wrapResultReturningFn(() => already, "stream-error");
      expect(wrapped()).toBe(already);
    });

    it("passes through an already-shaped { tag: 'err', val } return unchanged (same identity)", () => {
      const already = { tag: "err", val: { tag: "closed" } };
      const wrapped = wrapResultReturningFn(() => already, "stream-error");
      expect(wrapped()).toBe(already);
    });

    it("wraps an object with a `tag: 'ok'` key but extra fields — not a WIT result shape", () => {
      // Strict "exactly two own keys" gate. A domain object that
      // happens to carry `tag`/`val` plus extras is NOT mistaken for
      // an already-shaped result; it takes the wrap path.
      const rich = { tag: "ok", val: 1, extra: "context" };
      const wrapped = wrapResultReturningFn(() => rich, "stream-error");
      const out = wrapped() as { tag: string; val: unknown };
      expect(out.tag).toBe("ok");
      expect(out.val).toBe(rich);
    });

    it("wraps an object with `tag: 'row'` — non-'ok'|'err' tag falls through to wrap", () => {
      // Domain object whose `tag` uses an unrelated discriminant.
      const row = { tag: "row", val: [1, 2, 3] };
      const wrapped = wrapResultReturningFn(() => row, "stream-error");
      const out = wrapped() as { tag: string; val: unknown };
      expect(out.tag).toBe("ok");
      expect(out.val).toBe(row);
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

    it("passes through an async already-shaped { tag: 'ok', val } return unchanged", async () => {
      // Async pass-through path — mirrors the sync same-identity check.
      const already = { tag: "ok", val: 99 };
      const wrapped = wrapResultReturningFn(
        async () => already,
        "stream-error",
      );
      await expect(wrapped()).resolves.toBe(already);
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

describe("pickWrapShape — structural wrap-decision (FU-4)", () => {
  it("returns 'stream-error' for wasi:io/streams fns not in SHOULD_NOT_WRAP, at any 0.2.x tag", () => {
    for (const iface of [
      "wasi:io/streams@0.2.6",
      "wasi:io/streams@0.2.9",
      "wasi:io/streams@0.2.13",
    ]) {
      expect(pickWrapShape(iface, "[method]input-stream.read")).toBe(
        "stream-error",
      );
      expect(pickWrapShape(iface, "[method]output-stream.write")).toBe(
        "stream-error",
      );
      // A hypothetical new fn added to the interface — auto-wrapped
      // via structural detection, no per-fn allow-list edit needed.
      expect(
        pickWrapShape(iface, "[method]input-stream.hypothetical-new-op"),
      ).toBe("stream-error");
    }
  });

  it("returns undefined for wasi:io/streams subscribe fns (own<T> exclusion)", () => {
    for (const iface of [
      "wasi:io/streams@0.2.6",
      "wasi:io/streams@0.2.9",
    ]) {
      expect(pickWrapShape(iface, "[method]input-stream.subscribe")).toBe(
        undefined,
      );
      expect(pickWrapShape(iface, "[method]output-stream.subscribe")).toBe(
        undefined,
      );
    }
  });

  it("returns undefined for non-adapted interfaces (wasi:random, wasi:clocks, etc.)", () => {
    // Non-adapted interfaces preserve the pre-FU-4 behavior: raw
    // polyfill fn passed through unwrapped. Prevents the emitter
    // router for a `list<u8>`-returning `getRandomBytes` from
    // silently corrupting into `Uint8Array(0)` on a wrapped return.
    expect(pickWrapShape("wasi:random/random@0.2.9", "get-random-bytes")).toBe(
      undefined,
    );
    expect(
      pickWrapShape("wasi:clocks/monotonic-clock@0.2.9", "now"),
    ).toBe(undefined);
    expect(
      pickWrapShape("wasi:filesystem/types@0.2.9", "[method]descriptor.get-flags"),
    ).toBe(undefined);
  });

  it("handles interface keys without a version suffix", () => {
    // Defensive: an emitter or caller that ever hands a bare
    // pkg:ns/name (no @ver) still resolves through the prefix path.
    expect(pickWrapShape("wasi:io/streams", "[method]input-stream.read")).toBe(
      "stream-error",
    );
  });
});

describe("structural adapter — curated data footprint (FU-4)", () => {
  it("RESULT_ADAPTED_INTERFACES declares exactly one interface today (streams)", () => {
    // Canary: forces a matching update when a future adapter opts a
    // new interface into structural wrap (sockets, etc.). One entry
    // ≈ zero maintenance vs. the pre-FU-4 13-entry per-fn map.
    expect(Object.keys(RESULT_ADAPTED_INTERFACES)).toEqual(["wasi:io/streams"]);
    expect(RESULT_ADAPTED_INTERFACES["wasi:io/streams"]).toBe("stream-error");
  });

  it("SHOULD_NOT_WRAP declares exactly two exclusions today (subscribe fns)", () => {
    // Canary: this is the ONLY per-fn curated data in the structural
    // adapter. Any new own<T>-returning fn added to an adapted
    // interface must land here.
    expect(Object.keys(SHOULD_NOT_WRAP)).toEqual(["wasi:io/streams"]);
    const streams = SHOULD_NOT_WRAP["wasi:io/streams"]!;
    expect([...streams].sort()).toEqual([
      "[method]input-stream.subscribe",
      "[method]output-stream.subscribe",
    ]);
  });

  it("RESULT_SHAPE_ADAPTERS is preserved as a deprecated empty export for BC", () => {
    // Old per-fn map is retained as an empty object for anyone that
    // imported it directly. Wrap decision no longer consults it.
    expect(RESULT_SHAPE_ADAPTERS).toEqual({});
    expect(Object.isFrozen(RESULT_SHAPE_ADAPTERS)).toBe(true);
  });
});

describe("buildWasiImpls integration — structural wrap end-to-end", () => {
  it("wraps every wasi:io/streams fn structurally, at any 0.2.x tag", async () => {
    // Simulate a stubbed polyfill impl that mirrors the throws-on-error
    // convention the real wasi-polyfill io-streams plugin uses.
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
          // A fn NOT in the pre-FU-4 per-fn map — proves structural
          // wrap auto-covers additions without an allow-list edit.
          "[method]output-stream.hypothetical-new-op":
            async (_handle: number) => undefined,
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

      // Structural auto-wrap of a fn that would have needed a per-fn
      // map entry pre-FU-4. Zero-curation coverage.
      const newOp = routed["[method]output-stream.hypothetical-new-op"]!;
      await expect(newOp(1)).resolves.toEqual({ tag: "ok", val: undefined });
    }
  });

  it("leaves non-adapted wasi:random/random alone — bare Uint8Array survives to the emitter", async () => {
    // Regression guard: pre-FU-4 the per-fn map made this a no-op by
    // omission; under structural detection the interface-level opt-in
    // gate is what keeps the raw fn identity. Wrapping `getRandomBytes`
    // would silently corrupt the emitter's `Uint8Array.from(_r)` call
    // into `Uint8Array(0)`.
    const rawBytes = new Uint8Array([9, 8, 7, 6]);
    const rawFn = (_len: bigint) => rawBytes;
    const polyfill = stubPolyfill(async (ifaces) => {
      const imports: Record<string, Record<string, unknown>> = {};
      for (const iface of ifaces) {
        const key = `${iface.package}/${iface.name}@${iface.version}`;
        imports[key] = { "get-random-bytes": rawFn };
      }
      return { imports, loaded: ifaces, missing: [], denied: [] };
    });
    const { impls } = await buildWasiImpls(polyfill, [
      "wasi:random/random@0.2.9",
    ]);
    const routed = impls["wasi:random/random@0.2.9"]!["getRandomBytes"]!;
    // Reference-equality: bridge did NOT allocate a wrap around it.
    expect(routed).toBe(rawFn);
    // And the bare return survives unchanged for the emitter.
    expect(routed(32n)).toBe(rawBytes);
  });

  it("leaves wasi:filesystem/types alone — the plugin already returns tagged results", async () => {
    // The polyfill filesystem plugin returns { tag: "ok" | "err", val }
    // directly via the internal ok()/err() helpers. Pre-FU-4 the
    // per-fn map made this a no-op by omission; under FU-4 the
    // interface-level opt-in keeps the raw fn identity intact
    // (structural pass-through would also survive, but skipping the
    // wrap entirely preserves object identity for callers that
    // reference-check the routed fn).
    const already = { tag: "ok", val: 42n } as const;
    const rawFn = (_h: number) => already;
    const polyfill = stubPolyfill(async (ifaces) => {
      const imports: Record<string, Record<string, unknown>> = {};
      for (const iface of ifaces) {
        const key = `${iface.package}/${iface.name}@${iface.version}`;
        imports[key] = { "[method]descriptor.get-flags": rawFn };
      }
      return { imports, loaded: ifaces, missing: [], denied: [] };
    });
    const { impls } = await buildWasiImpls(polyfill, [
      "wasi:filesystem/types@0.2.6",
    ]);
    const getFlags = impls["wasi:filesystem/types@0.2.6"]![
      "[method]descriptor.get-flags"
    ]!;
    // Reference-equality: raw polyfill fn, not a wrap.
    expect(getFlags).toBe(rawFn);
    expect(getFlags(1)).toBe(already);
  });

  it("wraps calls in a fresh function (does not mutate the polyfill's own fn identity) for adapted ifaces", async () => {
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

  it("passes an already-shaped {tag,val} return through the wrap unchanged (double-wrap guard)", async () => {
    // A plugin that internally uses ok()/err() and returns
    // {tag:"ok", val: T} directly should NOT be double-wrapped into
    // {tag:"ok", val: {tag:"ok", val: T}}, even in adapted interfaces.
    const already = { tag: "ok", val: 123 };
    const polyfill = stubPolyfill(async (ifaces) => {
      const imports: Record<string, Record<string, unknown>> = {};
      for (const iface of ifaces) {
        const key = `${iface.package}/${iface.name}@${iface.version}`;
        imports[key] = {
          "[method]output-stream.check-write": () => already,
        };
      }
      return { imports, loaded: ifaces, missing: [], denied: [] };
    });
    const { impls } = await buildWasiImpls(polyfill, [
      "wasi:io/streams@0.2.9",
    ]);
    const routed = impls["wasi:io/streams@0.2.9"]![
      "[method]output-stream.check-write"
    ]!;
    // Same identity: the wrap detected the already-shaped return
    // and passed it through.
    expect(routed(1)).toBe(already);
  });
});
