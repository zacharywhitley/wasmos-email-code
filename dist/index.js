import {
  ACCEPTED_CAPS,
  Component,
  ComponentFunc,
  ComponentInstance,
  ComponentLinker,
  Engine,
  Store,
  StubKvNamespace,
  buildImportsFromCaps,
  configureHostJs,
  isAcceptedCap,
  makeHostJsImports,
  makeHttpImports,
  makeTimersImports,
  makeWebsocketImports,
  makeWorkersStubImports,
  setHttpFetchImpl,
  setWebsocketConnectionCls,
  unwrapArgs,
  wrapResults
} from "./chunk-BJCXT222.js";

// src/wasi-plumbing.ts
import {
  createPolyfill,
  createDevPolyfill
} from "@tegmentum/wasi-polyfill/wasip2";
import { randomPlugin } from "@tegmentum/wasi-polyfill/wasip2/plugins/random";
import {
  monotonicClockPlugin,
  wallClockPlugin
} from "@tegmentum/wasi-polyfill/wasip2/plugins/clocks";
import {
  pollPlugin,
  streamsPlugin,
  errorPlugin
} from "@tegmentum/wasi-polyfill/wasip2/plugins/io";
import {
  environmentPlugin,
  exitPlugin,
  stdinPlugin,
  stdoutPlugin,
  stderrPlugin
} from "@tegmentum/wasi-polyfill/wasip2/plugins/cli";
import {
  filesystemTypesPlugin,
  filesystemPreopensPlugin
} from "@tegmentum/wasi-polyfill/wasip2/plugins/filesystem";
var DEFAULT_WASI_INTERFACES = [
  "wasi:cli/environment@0.2.0",
  "wasi:cli/exit@0.2.0",
  "wasi:cli/stdin@0.2.0",
  "wasi:cli/stdout@0.2.0",
  "wasi:cli/stderr@0.2.0",
  "wasi:io/error@0.2.0",
  "wasi:io/streams@0.2.0",
  "wasi:filesystem/types@0.2.0",
  "wasi:filesystem/preopens@0.2.0",
  "wasi:random/random@0.2.0"
];
function buildDefaultPolyfill(mode) {
  const polyfill = mode === "dev" ? createDevPolyfill() : createPolyfill();
  polyfill.registerPlugin(randomPlugin);
  polyfill.registerPlugin(monotonicClockPlugin);
  polyfill.registerPlugin(wallClockPlugin);
  polyfill.registerPlugin(errorPlugin);
  polyfill.registerPlugin(pollPlugin);
  polyfill.registerPlugin(streamsPlugin);
  polyfill.registerPlugin(environmentPlugin);
  polyfill.registerPlugin(exitPlugin);
  polyfill.registerPlugin(stdinPlugin);
  polyfill.registerPlugin(stdoutPlugin);
  polyfill.registerPlugin(stderrPlugin);
  polyfill.registerPlugin(filesystemTypesPlugin);
  polyfill.registerPlugin(filesystemPreopensPlugin);
  return polyfill;
}
async function buildFreshWasi(interfaces, polyfillOrMode = "dev") {
  if (interfaces.length === 0) return {};
  const p = typeof polyfillOrMode === "string" ? buildDefaultPolyfill(polyfillOrMode) : polyfillOrMode;
  const { imports: raw } = await p.forInterfaces([...interfaces], {
    // jcoCompat rekeys the flat bindgen shape (`[method]descriptor.
    // read`) to jco's class shape (`Descriptor.prototype.read`).
    jcoCompat: true
  });
  const bare = {};
  for (const [key, value] of Object.entries(
    raw
  )) {
    bare[key.replace(/@[\d.]+$/, "")] = camelCaseMembers(value);
  }
  return bare;
}
function camelCaseMembers(iface) {
  const out = {};
  for (const [key, value] of Object.entries(iface)) {
    if (/^[A-Z]/.test(key)) {
      out[key] = value;
      continue;
    }
    const camel = key.replace(/-([a-z0-9])/g, (_, ch) => ch.toUpperCase());
    out[camel] = value;
  }
  return out;
}
export {
  ACCEPTED_CAPS,
  Component,
  ComponentFunc,
  ComponentInstance,
  ComponentLinker,
  DEFAULT_WASI_INTERFACES,
  Engine,
  Store,
  StubKvNamespace,
  buildDefaultPolyfill,
  buildFreshWasi,
  buildImportsFromCaps,
  camelCaseMembers,
  configureHostJs,
  isAcceptedCap,
  makeHostJsImports,
  makeHttpImports,
  makeTimersImports,
  makeWebsocketImports,
  makeWorkersStubImports,
  setHttpFetchImpl,
  setWebsocketConnectionCls,
  unwrapArgs,
  wrapResults
};
//# sourceMappingURL=index.js.map