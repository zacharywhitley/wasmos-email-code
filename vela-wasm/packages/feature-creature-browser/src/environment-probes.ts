// Default environment probes — the six checks WIT declares as
// `environment.*`. Ports the freestanding probes in feature-creature's
// `js/src/environment.js` to TypeScript so the vela package can
// self-satisfy the `feature-creature:engine/environment@0.2.0` import
// without pulling a runtime dep on the feature-creature repo.
//
// The WIT declares each probe as a sync `func() -> bool`, but some of
// the underlying JS implementations are inherently async (MessageChannel
// round-trip, live WebAssembly instantiate). Consumers must therefore
// `await runDefaultEnvironmentProbes(env)` BEFORE booting the wasm
// component and hand the pre-computed cache to the sync import wrappers
// `makeEnvironmentImpls` builds.

/**
 * The six-field boolean snapshot the WIT `environment-snapshot` record
 * carries. Fields use the WIT-lowercase-hyphenated names — the sync
 * wrappers below rehydrate the lowerCamel spelling wit-js-bindgen
 * expects at the wasm-import boundary.
 */
export interface EnvironmentSnapshotBooleans {
  "shared-memory": boolean;
  "shared-memory-transferable": boolean;
  "bigint-integration": boolean;
  "js-string-builtins": boolean;
  "streaming-compilation": boolean;
  jspi: boolean;
}

interface Probes {
  MessageChannel?: typeof MessageChannel;
  SharedArrayBuffer?: typeof SharedArrayBuffer;
  BigInt?: typeof BigInt;
  WebAssembly?: typeof WebAssembly;
}

// (module (func (export "f") (result i64) (i64.const 42)))
// Used to test whether the engine surfaces i64 results as JS BigInt.
const BIGINT_PROBE = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x01, 0x60, 0x00,
  0x01, 0x7e, 0x03, 0x02, 0x01, 0x00, 0x07, 0x05, 0x01, 0x01, 0x66, 0x00, 0x00,
  0x0a, 0x06, 0x01, 0x04, 0x00, 0x42, 0x2a, 0x0b,
]);

// (module (import "wasm:js-string" "test" (func (param externref) (result i32))))
// Validates only against an engine that recognises the js-string builtin
// namespace when the `builtins` compile option is honoured.
const JS_STRING_PROBE = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x06, 0x01, 0x60, 0x01,
  0x6f, 0x01, 0x7f, 0x02, 0x17, 0x01, 0x0e, 0x77, 0x61, 0x73, 0x6d, 0x3a, 0x6a,
  0x73, 0x2d, 0x73, 0x74, 0x72, 0x69, 0x6e, 0x67, 0x04, 0x74, 0x65, 0x73, 0x74,
  0x00, 0x00,
]);

// (module (func (export "f") (result i32) (i32.const 0)))
// A trivial, non-suspending export — enough to prove
// `WebAssembly.promising` accepts a real Wasm function.
const NOP_I32_PROBE = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x05, 0x01, 0x60, 0x00,
  0x01, 0x7f, 0x03, 0x02, 0x01, 0x00, 0x07, 0x05, 0x01, 0x01, 0x66, 0x00, 0x00,
  0x0a, 0x06, 0x01, 0x04, 0x00, 0x41, 0x00, 0x0b,
]);

function probeSharedMemory(p: Probes): boolean {
  try {
    return (
      typeof p.SharedArrayBuffer === "function" &&
      new p.SharedArrayBuffer(1) instanceof p.SharedArrayBuffer
    );
  } catch {
    return false;
  }
}

async function probeSharedMemoryTransferable(p: Probes): Promise<boolean> {
  if (!probeSharedMemory(p)) return false;
  if (typeof p.MessageChannel !== "function") return false;
  try {
    const sab = new (p.SharedArrayBuffer as typeof SharedArrayBuffer)(1);
    return await new Promise<boolean>((resolve) => {
      let settled = false;
      const done = (value: boolean) => {
        if (settled) return;
        settled = true;
        try {
          port1.close();
        } catch {}
        try {
          port2.close();
        } catch {}
        resolve(value);
      };
      const { port1, port2 } = new (p.MessageChannel as typeof MessageChannel)();
      port1.onmessage = (ev: MessageEvent) => {
        const data = ev.data;
        done(
          data instanceof (p.SharedArrayBuffer as typeof SharedArrayBuffer) &&
            (data as SharedArrayBuffer).byteLength === 1,
        );
      };
      port1.onmessageerror = () => done(false);
      try {
        port2.postMessage(sab);
      } catch {
        done(false);
      }
    });
  } catch {
    return false;
  }
}

function probeStreamingCompilation(p: Probes): boolean {
  try {
    return (
      typeof p.WebAssembly !== "undefined" &&
      typeof (p.WebAssembly as typeof WebAssembly).compileStreaming === "function"
    );
  } catch {
    return false;
  }
}

async function probeBigintIntegration(p: Probes): Promise<boolean> {
  try {
    if (typeof p.BigInt !== "function") return false;
    if (typeof p.WebAssembly === "undefined") return false;
    const { instance } = await (p.WebAssembly as typeof WebAssembly).instantiate(
      BIGINT_PROBE,
      {},
    );
    const f = instance.exports["f"];
    if (typeof f !== "function") return false;
    return typeof (f as () => unknown)() === "bigint";
  } catch {
    return false;
  }
}

async function probeJspi(p: Probes): Promise<boolean> {
  try {
    if (typeof p.WebAssembly === "undefined") return false;
    const wa = p.WebAssembly as unknown as {
      promising?: (fn: unknown) => unknown;
      instantiate: (typeof WebAssembly)["instantiate"];
    };
    if (typeof wa.promising !== "function") return false;
    const { instance } = await wa.instantiate(NOP_I32_PROBE, {});
    const f = instance.exports["f"];
    if (typeof f !== "function") return false;
    const wrapped = wa.promising(f);
    if (typeof wrapped !== "function") return false;
    const result = (wrapped as () => unknown)();
    if (result === null || typeof result !== "object") return false;
    if (typeof (result as { then?: unknown }).then !== "function") return false;
    await (result as Promise<unknown>);
    return true;
  } catch {
    return false;
  }
}

async function probeJsStringBuiltins(p: Probes): Promise<boolean> {
  if (typeof p.WebAssembly === "undefined") return false;
  const wa = p.WebAssembly as typeof WebAssembly & {
    validate?: (bytes: Uint8Array, opts?: unknown) => boolean;
  };
  const options = { builtins: ["js-string"] };
  try {
    if (wa.validate && wa.validate(JS_STRING_PROBE, options) === true) return true;
  } catch {
    // fall through
  }
  try {
    await (wa as unknown as {
      instantiate: (b: Uint8Array, i?: unknown, o?: unknown) => Promise<unknown>;
    }).instantiate(JS_STRING_PROBE, {}, options);
    return true;
  } catch {
    return false;
  }
}

/**
 * Run all six default environment probes against the given global
 * object. Pass `globalThis` in a normal browser page; pass an injected
 * mock for tests. Every field on the returned record is a boolean —
 * any thrown probe becomes `false`.
 */
export async function runDefaultEnvironmentProbes(
  scope: Probes = globalThis as unknown as Probes,
): Promise<EnvironmentSnapshotBooleans> {
  const [sharedMemory, sharedMemoryTransferable, streaming, bigint, jsStrings, jspi] =
    await Promise.all([
      Promise.resolve().then(() => probeSharedMemory(scope)),
      probeSharedMemoryTransferable(scope),
      Promise.resolve().then(() => probeStreamingCompilation(scope)),
      probeBigintIntegration(scope),
      probeJsStringBuiltins(scope),
      probeJspi(scope),
    ]);
  return {
    "shared-memory": sharedMemory,
    "shared-memory-transferable": sharedMemoryTransferable,
    "bigint-integration": bigint,
    "js-string-builtins": jsStrings,
    "streaming-compilation": streaming,
    jspi,
  };
}

/**
 * Build the sync-shaped implementer object the wit-js-bindgen
 * runtime-guest emitter expects for
 * `feature-creature:engine/environment@0.2.0`. The `cache` argument is
 * the snapshot `runDefaultEnvironmentProbes` returned — every function
 * on the returned object just reads from it, satisfying the WIT's
 * sync-declared boolean returns.
 *
 * The interface field names are the lowerCamel forms
 * `wit-js-bindgen` uses at the wasm-import boundary
 * (`sharedMemory` not `shared-memory`).
 */
export function makeEnvironmentImpls(cache: EnvironmentSnapshotBooleans) {
  return {
    sharedMemory: () => cache["shared-memory"],
    sharedMemoryTransferable: () => cache["shared-memory-transferable"],
    bigintIntegration: () => cache["bigint-integration"],
    jsStringBuiltins: () => cache["js-string-builtins"],
    streamingCompilation: () => cache["streaming-compilation"],
    jspi: () => cache.jspi,
  };
}
