// TypeScript proof harness — verifies the generated `embedder.d.ts`
// surface type-checks under `tsc --strict`. Run at build time via the
// `typecheck` npm script; the runtime harness lives in `harness.mjs`.
//
// This file *never* executes — its only job is to catch drift in the
// generated types the Node harness relies on. If wit-js-bindgen changes
// the emitted shape, this file will fail to type-check and the CI
// signal is loud.
//
// We import types only from the `.d.ts` (no runtime import of the
// paired `.mjs`) so that TypeScript's module resolution doesn't have
// to bridge the `.d.ts` <-> `.mjs` split. The Node harness itself
// verifies the runtime side.
import type {
  Imports,
  Exports,
  WasmosHostEmbedderCallbacks,
  ImportSatisfaction,
  HostProvider,
  RuntimeInstance,
  Error as EmbedderError,
} from "../generated/embedder.d.ts";

declare const process: { hrtime: { bigint(): bigint } };
declare const instantiate: (
  module: WebAssembly.Module | Promise<WebAssembly.Module>,
  imports?: Imports,
) => Promise<Exports>;

// Callbacks the host must satisfy per ADR-006 `embedder-callbacks`.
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

async function proveTypes(module: WebAssembly.Module): Promise<Exports> {
  const exports = await instantiate(module, imports);

  // HostProvider constructor takes (interface-name, num-funcs).
  const provider: HostProvider = new exports.HostProvider(
    "wasip2:host/primitives@0.1.0",
    12,
  );
  const sat: ImportSatisfaction = {
    interfaceName: "wasip2:host/primitives@0.1.0",
    provider,
  };

  // Static factory returns a variant result.
  const componentBytes: number[] = [];
  const attempt = exports.RuntimeInstance.instantiate(componentBytes, [sat]);
  if (attempt.tag === "ok") {
    const inst: RuntimeInstance = attempt.val;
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

void proveTypes;
