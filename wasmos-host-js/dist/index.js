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
  getContinuityKvProtocol,
  getContinuitySubstrateProtocol,
  getHostKvProtocol,
  isAcceptedCap,
  makeContinuityKvImports as makeContinuityKvImports2,
  makeContinuitySubstrateImports,
  makeHostJsImports,
  makeHostKvImports,
  makeHttpImports,
  makeTimersImports,
  makeWebsocketImports,
  makeWorkersStubImports,
  setContinuityKvProtocol,
  setContinuitySubstrateProtocol,
  setHostKvProtocol,
  setHttpFetchImpl,
  setWebsocketConnectionCls,
  unwrapArgs,
  wrapResults
} from "./chunk-VYMKQ2FP.js";
import {
  ContinuityKvProtocol,
  FenceError,
  FenceGuard,
  KvProtocol,
  SubstrateProtocol,
  makeContinuityKvImports,
  makeKvImports,
  makeSubstrateImports
} from "./chunk-Y2F37U4L.js";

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

// src/browser-fetch-async.ts
function hasDuplexFetch() {
  try {
    return typeof Request !== "undefined" && "duplex" in Request.prototype;
  } catch {
    return false;
  }
}
var METHOD_WIRE = {
  get: "GET",
  head: "HEAD",
  post: "POST",
  put: "PUT",
  delete: "DELETE",
  patch: "PATCH",
  options: "OPTIONS",
  connect: "CONNECT",
  trace: "TRACE"
};
function methodToWire(m) {
  if (m.kind === "other") return m.name.toUpperCase();
  return METHOD_WIRE[m.kind];
}
function classifyError(err, url) {
  const msg = err instanceof Error ? err.message : String(err);
  const lower = msg.toLowerCase();
  if (err instanceof DOMException && (err.name === "AbortError" || err.name === "TimeoutError")) {
    if (err.name === "TimeoutError" || lower.includes("timeout")) {
      return { kind: "timeout" };
    }
    return { kind: "aborted" };
  }
  if (lower.includes("timeout") || lower.includes("timed out")) {
    return { kind: "timeout" };
  }
  if (lower.includes("dns") || lower.includes("enotfound") || lower.includes("name not resolved")) {
    let host = url;
    try {
      host = new URL(url).host;
    } catch {
    }
    return { kind: "dns", host };
  }
  if (lower.includes("tls") || lower.includes("ssl") || lower.includes("certificate") || lower.includes("cert_")) {
    return { kind: "tls", message: msg };
  }
  if (lower.includes("invalid url") || err instanceof TypeError && lower.includes("url")) {
    return { kind: "invalid-url" };
  }
  return { kind: "network", message: msg };
}
async function fetchAsyncSend(req) {
  try {
    new URL(req.url);
  } catch {
    return { ok: false, error: { kind: "invalid-url" } };
  }
  const timeoutMs = req.timeoutNs !== void 0 ? Number(req.timeoutNs / 1000000n) : 3e4;
  const controller = new AbortController();
  const timer = setTimeout(
    () => controller.abort(new DOMException("timeout", "TimeoutError")),
    timeoutMs
  );
  const headers = new Headers();
  for (const h of req.headers) {
    headers.append(h.name, h.value);
  }
  const method = methodToWire(req.method);
  const wantsBody = method !== "GET" && method !== "HEAD";
  const init = {
    method,
    headers,
    signal: controller.signal
  };
  if (wantsBody) {
    if (hasDuplexFetch()) {
      init.body = req.body;
      init.duplex = "half";
    } else {
      const chunks = [];
      const reader = req.body.getReader();
      try {
        for (; ; ) {
          const { done, value } = await reader.read();
          if (done) break;
          if (value) chunks.push(value);
        }
      } catch (err) {
        clearTimeout(timer);
        return { ok: false, error: classifyError(err, req.url) };
      }
      let total = 0;
      for (const c of chunks) total += c.byteLength;
      const buf = new Uint8Array(total);
      let offset = 0;
      for (const c of chunks) {
        buf.set(c, offset);
        offset += c.byteLength;
      }
      init.body = buf;
    }
  } else {
    try {
      const reader = req.body.getReader();
      while (true) {
        const { done } = await reader.read();
        if (done) break;
      }
    } catch {
    }
  }
  let response;
  try {
    response = await globalThis.fetch(req.url, init);
  } catch (err) {
    clearTimeout(timer);
    return { ok: false, error: classifyError(err, req.url) };
  }
  clearTimeout(timer);
  const respHeaders = [];
  response.headers.forEach((value, name) => {
    respHeaders.push({ name, value });
  });
  const head = {
    status: response.status,
    headers: respHeaders
  };
  const body = response.body ?? emptyStream();
  return { ok: true, head, body };
}
function emptyStream() {
  return new ReadableStream({
    start(controller) {
      controller.close();
    }
  });
}
export {
  ACCEPTED_CAPS,
  Component,
  ComponentFunc,
  ComponentInstance,
  ComponentLinker,
  ContinuityKvProtocol,
  DEFAULT_WASI_INTERFACES,
  Engine,
  FenceError,
  FenceGuard,
  KvProtocol,
  Store,
  StubKvNamespace,
  SubstrateProtocol,
  buildDefaultPolyfill,
  buildFreshWasi,
  buildImportsFromCaps,
  camelCaseMembers,
  configureHostJs,
  fetchAsyncSend,
  getContinuityKvProtocol,
  getContinuitySubstrateProtocol,
  getHostKvProtocol,
  hasDuplexFetch,
  isAcceptedCap,
  makeContinuityKvImports2 as makeContinuityKvImports,
  makeContinuityKvImports as makeContinuityKvImportsBound,
  makeContinuitySubstrateImports,
  makeHostJsImports,
  makeHostKvImports,
  makeHttpImports,
  makeKvImports,
  makeSubstrateImports,
  makeTimersImports,
  makeWebsocketImports,
  makeWorkersStubImports,
  setContinuityKvProtocol,
  setContinuitySubstrateProtocol,
  setHostKvProtocol,
  setHttpFetchImpl,
  setWebsocketConnectionCls,
  unwrapArgs,
  wrapResults
};
//# sourceMappingURL=index.js.map