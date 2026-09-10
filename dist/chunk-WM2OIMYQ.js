import {
  ContinuityKvProtocol,
  FenceGuard,
  KvProtocol,
  SubstrateProtocol,
  makeContinuityKvImports,
  makeKvImports,
  makeSubstrateImports
} from "./chunk-Y2F37U4L.js";

// src/kv-browser.ts
function makeInMemoryKvForBrowser() {
  const protocol = new KvProtocol();
  return { protocol, imports: makeKvImports(protocol) };
}

// src/continuity-browser.ts
function makeContinuityBundleForBrowser(options) {
  const fence = new FenceGuard(options.workloadId, options.generation);
  const substrate = new SubstrateProtocol({ fence });
  const kvProtocol = new ContinuityKvProtocol({ kv: options.kv });
  return {
    fence,
    substrate,
    kvProtocol,
    substrateImports: makeSubstrateImports(substrate),
    kvImports: makeContinuityKvImports(kvProtocol)
  };
}

export {
  makeInMemoryKvForBrowser,
  makeContinuityBundleForBrowser
};
//# sourceMappingURL=chunk-WM2OIMYQ.js.map