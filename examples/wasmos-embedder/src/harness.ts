// TypeScript proof harness — verifies BOTH generator surfaces
// (`wit-js-bindgen` and `jco`) type-check under `tsc --strict`. Runs at
// build time via the `typecheck` npm script; the runtime harness lives
// in `harness.mjs`.
//
// This file *never* executes — its only job is to catch drift in the
// generated types the Node harness relies on. If either generator
// changes the emitted shape, this file will fail to type-check.

// -----------------------------------------------------------------
// wit-js-bindgen consumer bindings (core-module consumer). Emitted
// from `wit/wasmos-host/embedder.wit` (framework WIT, post-Task-43
// unhoist).
// -----------------------------------------------------------------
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

// -----------------------------------------------------------------
// jco-transpiled component bindings. Emitted from the componentized
// wasmcm_runtime_guest.component.wasm by
// `@bytecodealliance/jco transpile`.
// -----------------------------------------------------------------
import type {
  HostProvider as JcoHostProvider,
  RuntimeInstance as JcoRuntimeInstance,
  ImportSatisfaction as JcoImportSatisfaction,
} from "../generated/jco/interfaces/wasmos-host-embedder-api.d.ts";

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

// -----------------------------------------------------------------
// jco path — a JS host imports the transpiled component. Types are
// asserted the same way but through jco's shape (Uint8Array args,
// throw-on-error instead of `{tag:"err"}`).
// -----------------------------------------------------------------

declare const jcoHostProviderCtor: typeof JcoHostProvider;
declare const jcoRuntimeInstanceStatic: {
  instantiate(
    componentBytes: Uint8Array,
    imports: Array<JcoImportSatisfaction>,
  ): JcoRuntimeInstance;
};

function proveJcoTypes(componentBytes: Uint8Array): void {
  const provider = new jcoHostProviderCtor("wasip2:host/primitives@0.1.0", 3);
  const inst = jcoRuntimeInstanceStatic.instantiate(componentBytes, [
    { interfaceName: "wasip2:host/primitives@0.1.0", provider },
  ]);
  const wit: string = inst.introspect();
  void wit;
  const call: Uint8Array = inst.callExport("elapsed", new Uint8Array(20));
  void call;
}

void proveJcoTypes;
