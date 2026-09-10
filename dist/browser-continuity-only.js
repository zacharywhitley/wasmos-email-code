import {
  makeContinuityBundleForBrowser,
  makeInMemoryKvForBrowser
} from "./chunk-WM2OIMYQ.js";
import {
  ContinuityKvProtocol,
  FenceError,
  FenceGuard,
  KvProtocol,
  SubstrateProtocol,
  committed,
  internalError,
  makeContinuityKvImports,
  makeKvImports,
  makeSubstrateImports,
  rejected,
  uncertain,
  unknownNamespaceError
} from "./chunk-Y2F37U4L.js";

// src/browser-continuity-only.ts
function makeContinuityOnlyImports(options = {}) {
  const workloadId = options.workloadId ?? { high: 0n, low: 0n };
  const generation = options.generation ?? { value: 0n };
  const kv = options.kv ?? new KvProtocol();
  const fence = new FenceGuard(workloadId, generation);
  const substrate = new SubstrateProtocol({ fence });
  const kvProtocol = new ContinuityKvProtocol({ kv });
  return {
    fence,
    substrate,
    kv,
    kvProtocol,
    imports: {
      "wasmos:host/kv": makeKvImports(kv),
      "wasmos:continuity/substrate": makeSubstrateImports(substrate),
      "wasmos:continuity/kv": makeContinuityKvImports(kvProtocol)
    }
  };
}
export {
  ContinuityKvProtocol,
  FenceError,
  FenceGuard,
  KvProtocol,
  SubstrateProtocol,
  committed,
  internalError,
  makeContinuityBundleForBrowser,
  makeContinuityKvImports,
  makeContinuityOnlyImports,
  makeInMemoryKvForBrowser,
  makeKvImports,
  makeSubstrateImports,
  rejected,
  uncertain,
  unknownNamespaceError
};
//# sourceMappingURL=browser-continuity-only.js.map