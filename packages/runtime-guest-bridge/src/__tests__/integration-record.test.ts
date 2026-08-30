import { describe, expect, it } from "vitest";
import { pathToFileURL } from "node:url";
import { resolve as resolvePath } from "node:path";
import { makeStubDriver } from "../dispatch.js";

// The W1a runtime-guest emitter inlines every wire concern (25-tag
// byte-frame codec, per-type encoders + decoders) into the generated
// `.mjs`. To keep the bridge honest, this test loads a verbatim
// snapshot copy of the emitter's output (see `fixtures/README.md`),
// wires it up against the bridge's stub driver, and asserts a typed
// call round-trips through the codec exactly the way a real
// consumer would experience it under W1c.
//
// If this test ever breaks after the emitter's codec is regenerated,
// re-copy the fixture — the bridge is not the arbiter of the byte-
// frame wire format, wasm-cm's `wasmcm-runtime-guest` crate is.

const FIXTURE = pathToFileURL(
  resolvePath(__dirname, "fixtures/record.runtime-guest.mjs"),
).href;

// The 06-record fixture defines: `record point { x: f32, y: f32 }`,
// `export translate: func(p: point) -> point`. The stub driver plays
// the runtime-guest and echoes the argument frame back as-is (the
// argument encoding for `translate(p)` is a single `record point`,
// and so is the return — so echo is a valid `translate` impl).

describe("integration: record fixture (06-record)", () => {
  it("bindRuntimeGuest surface has the freestanding export at the top level", async () => {
    const mod = (await import(FIXTURE)) as {
      bindRuntimeGuest: (driver: unknown, instanceHandle: number) => Record<string, unknown>;
      encodeFrame: (values: unknown[]) => Uint8Array;
      decodeFrame: (bytes: Uint8Array) => unknown[];
    };
    expect(typeof mod.bindRuntimeGuest).toBe("function");
    expect(typeof mod.encodeFrame).toBe("function");
    expect(typeof mod.decodeFrame).toBe("function");

    const driver = makeStubDriver();
    const api = mod.bindRuntimeGuest(driver, 42) as Record<string, unknown>;
    expect(typeof api["translate"]).toBe("function");
  });

  it("typed call round-trips a record through encode → callExport → decode", async () => {
    const mod = (await import(FIXTURE)) as {
      bindRuntimeGuest: (driver: unknown, instanceHandle: number) => {
        translate: (p: { x: number; y: number }) => { x: number; y: number };
      };
    };

    const driver = makeStubDriver();
    // Echo the frame back — the argument encoding of `translate(p)`
    // is exactly one `record point`, matching the return encoding.
    driver.onExport("translate", (argFrame) => argFrame);

    const api = mod.bindRuntimeGuest(driver, 42);
    const result = api.translate({ x: 1.5, y: -2.25 });
    expect(result).toEqual({ x: 1.5, y: -2.25 });

    expect(driver.exportCalls.length).toBe(1);
    expect(driver.exportCalls[0]!.exportName).toBe("translate");
    expect(driver.exportCalls[0]!.instanceHandle).toBe(42);
  });

  it("encodeFrame produces a byte-frame that decodeFrame reads back losslessly", async () => {
    const { encodeFrame, decodeFrame } = (await import(FIXTURE)) as {
      encodeFrame: (values: unknown[]) => Uint8Array;
      decodeFrame: (bytes: Uint8Array) => unknown[];
    };
    // A one-of-each smoke sweep across the codec's tag surface — the
    // bridge does not host the codec, but round-tripping is the cheap
    // way to notice if a copy-and-paste ever accidentally drops one.
    const values = [
      { tag: "bool", val: true },
      { tag: "s32", val: -7 },
      { tag: "u32", val: 12345 },
      { tag: "u64", val: 42n },
      { tag: "f64", val: 3.5 },
      { tag: "char", val: "\u{1F60A}" },
      { tag: "string", val: "hello" },
      {
        tag: "record",
        fields: [
          { name: "x", value: { tag: "f32", val: 1.25 } },
          { name: "y", value: { tag: "f32", val: -2.5 } },
        ],
      },
      { tag: "list", items: [{ tag: "u8", val: 1 }, { tag: "u8", val: 2 }] },
      { tag: "option", value: null },
      { tag: "result", ok: true, payload: { tag: "u32", val: 9 } },
      { tag: "own", handle: 7 },
      { tag: "borrow", handle: 8 },
    ];
    const bytes = encodeFrame(values);
    const back = decodeFrame(bytes);
    expect(back).toEqual(values);
  });
});
