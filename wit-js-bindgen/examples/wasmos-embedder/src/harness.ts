// TypeScript proof harness — verifies the wit-js-bindgen consumer
// surface type-checks under `tsc --strict`. Runs at build time via
// the `typecheck` npm script; the runtime harness lives in
// `harness.mjs`.
//
// This file *never* executes — its only job is to catch drift in the
// wit-js-bindgen-generated types the Node harness reads for shape
// checks. If the generator changes the emitted shape, this file will
// fail to type-check.
//
// jco is not covered here — the runtime lane no longer uses jco; the
// raw runtime-guest is loaded via Node's built-in WebAssembly and
// driven through hand-written closures.

import type {
  Imports,
  Exports,
  WasmosHostEmbedderCallbacks,
  WasmosHostEmbedderApi,
  ImportSatisfaction,
  HostProvider as WjHostProvider,
  RuntimeInstance as WjRuntimeInstance,
  Error as EmbedderError,
} from "../generated/embedder.d.ts";

declare const process: { hrtime: { bigint(): bigint } };

// wit-js-bindgen path — a JS host satisfies `embedder-callbacks` and
// instantiates the runtime-guest CORE module directly.
declare const instantiate: (
  module: WebAssembly.Module | Promise<WebAssembly.Module>,
  imports?: Imports,
) => Promise<Exports>;

const callbacks: WasmosHostEmbedderCallbacks = {
  hostCall: (providerHandle, funcIdx, args) => {
    void providerHandle;
    void funcIdx;
    void args;
    return { tag: "err", val: "not implemented" };
  },
  nowMonotonicNs: () => process.hrtime.bigint(),
  readRandom: (len) => {
    const out = new Array<number>(len);
    for (let i = 0; i < len; i++) out[i] = 0;
    return out;
  },
};

const imports: Imports = {
  "wasmos:host/embedder-callbacks@0.1.0": callbacks,
};

async function proveWitjsTypes(module: WebAssembly.Module): Promise<Exports> {
  const exports = await instantiate(module, imports);
  const api: WasmosHostEmbedderApi = exports["wasmos:host/embedder-api@0.1.0"];

  // HostProvider constructor takes (interface-name, num-funcs).
  const provider: WjHostProvider = new api.HostProvider(
    "wasip2:host/primitives@0.1.0",
    12,
  );
  const sat: ImportSatisfaction = {
    interfaceName: "wasip2:host/primitives@0.1.0",
    provider,
  };

  // Static factory returns a variant result.
  const componentBytes: number[] = [];
  const attempt = api.RuntimeInstance.instantiate(componentBytes, [sat]);
  if (attempt.tag === "ok") {
    const inst: WjRuntimeInstance = attempt.val;
    const wit: string = inst.introspect();
    void wit;
    const call = inst.callExport("run", []);
    if (call.tag === "err") {
      const err: EmbedderError = call.val;
      void err;
    }
    inst[Symbol.dispose]();
  }

  provider[Symbol.dispose]();
  return exports;
}

void proveWitjsTypes;
