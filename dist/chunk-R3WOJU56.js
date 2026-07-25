// src/caps.ts
import { createPolyfill, createSafePolicy } from "@tegmentum/wasi-polyfill/wasip2";
import { randomPlugin } from "@tegmentum/wasi-polyfill/wasip2/plugins/random";
import {
  monotonicClockPlugin,
  wallClockPlugin
} from "@tegmentum/wasi-polyfill/wasip2/plugins/clocks";
import { pollPlugin, streamsPlugin, errorPlugin } from "@tegmentum/wasi-polyfill/wasip2/plugins/io";
var ACCEPTED_CAPS = [
  "wasi",
  "wasi-p2",
  "wasi-p2-pure",
  "workers:kv",
  "browser:console",
  "browser:fetch",
  "browser:storage"
];
function isAcceptedCap(name) {
  return ACCEPTED_CAPS.includes(name);
}
async function buildImportsFromCaps(grants, interfaces) {
  const polyfill = createPolyfill({ policy: createSafePolicy() });
  polyfill.registerPlugin(randomPlugin);
  polyfill.registerPlugin(monotonicClockPlugin);
  polyfill.registerPlugin(wallClockPlugin);
  polyfill.registerPlugin(errorPlugin);
  polyfill.registerPlugin(pollPlugin);
  polyfill.registerPlugin(streamsPlugin);
  const allowFull = grants.some((g) => g.name === "wasi" || g.name === "wasi-p2");
  const allowPure = grants.some((g) => g.name === "wasi-p2-pure");
  if (!allowFull && !allowPure) {
    return {};
  }
  const { imports } = await polyfill.forInterfaces([...interfaces]);
  return imports;
}

// src/marshal.ts
function unwrapArgs(entries, paramCount) {
  const roots = entries.slice(0, paramCount);
  return roots.map((root) => unwrapNode(root, entries));
}
function wrapResults(results) {
  const arena = new Array(results.length).fill(void 0);
  results.forEach((v, i) => {
    arena[i] = wrapNode(v, arena);
  });
  return arena.map((v, i) => {
    if (v === void 0) throw new Error(`wrap: arena hole at index ${i}`);
    return v;
  });
}
function unwrapNode(node, arena) {
  switch (node.tag) {
    // Primitives — self-contained.
    case "cv-bool":
    case "cv-s8":
    case "cv-s16":
    case "cv-s32":
    case "cv-u8":
    case "cv-u16":
    case "cv-u32":
    case "cv-s64":
    case "cv-u64":
    case "cv-f32":
    case "cv-f64":
    case "cv-char":
    case "cv-string":
      return node.val;
    // Typed-primitive list fast paths — pass the payload through.
    case "cv-list-u8":
    case "cv-list-s32":
    case "cv-list-u32":
    case "cv-list-s64":
    case "cv-list-u64":
    case "cv-list-string":
      return node.val;
    case "cv-kv-strings": {
      const flat = node.val;
      if (flat.length % 2 !== 0) {
        throw new Error(`cv-kv-strings: payload length ${flat.length} is not even`);
      }
      const out = [];
      for (let i = 0; i < flat.length; i += 2) out.push([flat[i], flat[i + 1]]);
      return out;
    }
    // Container cases — recurse through the arena.
    case "cv-list":
    case "cv-tuple": {
      const indices = node.val;
      return indices.map((i) => followRef(i, arena));
    }
    case "cv-record": {
      const fields = node.val;
      const obj = {};
      for (const f of fields) obj[f.name] = followRef(f.value, arena);
      return obj;
    }
    case "cv-variant": {
      const v = node.val;
      return v.payload === void 0 ? { tag: v.case } : { tag: v.case, val: followRef(v.payload, arena) };
    }
    case "cv-option": {
      const idx = node.val;
      return idx === void 0 ? void 0 : followRef(idx, arena);
    }
    case "cv-result-ok": {
      const idx = node.val;
      return idx === void 0 ? { tag: "ok" } : { tag: "ok", val: followRef(idx, arena) };
    }
    case "cv-result-err": {
      const idx = node.val;
      return idx === void 0 ? { tag: "err" } : { tag: "err", val: followRef(idx, arena) };
    }
    case "cv-enum":
      return node.val;
    case "cv-flags":
      return node.val;
    default:
      throw new Error(`unwrap: unknown component-val tag ${JSON.stringify(node.tag)}`);
  }
}
function followRef(idx, arena) {
  const entry = arena[idx];
  if (entry === void 0) {
    throw new Error(`unwrap: arena index ${idx} out of range (arena size ${arena.length})`);
  }
  return unwrapNode(entry, arena);
}
function looksLikeResult(v) {
  const t = v.tag;
  return t === "ok" || t === "err";
}
function looksLikeVariant(v) {
  const t = v.tag;
  return typeof t === "string";
}
function wrapNode(v, arena) {
  if (v === void 0 || v === null) return { tag: "cv-option", val: void 0 };
  if (typeof v === "boolean") return { tag: "cv-bool", val: v };
  if (typeof v === "number") {
    return Number.isInteger(v) && v >= -2147483648 && v <= 2147483647 ? { tag: "cv-s32", val: v } : { tag: "cv-f64", val: v };
  }
  if (typeof v === "bigint") return { tag: "cv-s64", val: v };
  if (typeof v === "string") return { tag: "cv-string", val: v };
  if (v instanceof Uint8Array) return { tag: "cv-list-u8", val: v };
  if (v instanceof Int32Array) {
    return { tag: "cv-list-s32", val: Array.from(v) };
  }
  if (v instanceof Uint32Array) {
    return { tag: "cv-list-u32", val: Array.from(v) };
  }
  if (v instanceof BigInt64Array) {
    return { tag: "cv-list-s64", val: Array.from(v) };
  }
  if (v instanceof BigUint64Array) {
    return { tag: "cv-list-u64", val: Array.from(v) };
  }
  if (Array.isArray(v)) {
    if (v.every((item) => typeof item === "string")) {
      return { tag: "cv-list-string", val: v };
    }
    const indices = v.map((item) => pushArena(wrapNode(item, arena), arena));
    return { tag: "cv-list", val: indices };
  }
  if (typeof v === "object") {
    if (looksLikeResult(v)) {
      const payload = "val" in v && v.val !== void 0 ? pushArena(wrapNode(v.val, arena), arena) : void 0;
      return v.tag === "ok" ? { tag: "cv-result-ok", val: payload } : { tag: "cv-result-err", val: payload };
    }
    if (looksLikeVariant(v)) {
      const payload = "val" in v && v.val !== void 0 ? pushArena(wrapNode(v.val, arena), arena) : void 0;
      return { tag: "cv-variant", val: { case: v.tag, payload } };
    }
    const fields = [];
    for (const [name, val] of Object.entries(v)) {
      fields.push({ name, value: pushArena(wrapNode(val, arena), arena) });
    }
    return { tag: "cv-record", val: fields };
  }
  throw new Error(`wrap: cannot marshal JS value of type ${typeof v} into component-val`);
}
function pushArena(node, arena) {
  arena.push(node);
  return arena.length - 1;
}

// src/host-js.ts
var _nestedComponents = [];
var _features = [];
var _deniedCapPrefixes = [];
function configureHostJs(options) {
  _nestedComponents = options.nestedComponents ?? [];
  _features = options.features ?? [];
  _deniedCapPrefixes = options.deniedCapPrefixes ?? [];
}
var Engine = class {
};
var Store = class {
  limits = {};
  constructor(_engine) {
  }
  setLimits(limits) {
    this.limits = limits;
  }
};
var Component = class _Component {
  constructor(bytes) {
    this.bytes = bytes;
  }
  bytes;
  static fromBinary(_engine, bytes) {
    return new _Component(bytes.slice());
  }
};
var ComponentLinker = class {
  grants = [];
  constructor(_engine) {
  }
  grantCap(name, scope) {
    if (!isAcceptedCap(name)) {
      throw new Error(`unknown cap ${JSON.stringify(name)}`);
    }
    for (const { prefix, reason } of _deniedCapPrefixes) {
      if (name.startsWith(prefix)) {
        throw new Error(
          `cap ${JSON.stringify(name)} denied by host: ${reason}`
        );
      }
    }
    this.grants.push({ name, scope });
  }
  /**
   * Synchronous by design (see file header). Looks up the incoming
   * component in the pre-registered list; instantiates the matching
   * pre-transpiled sync entry.
   */
  instantiate(_store, component) {
    const entry = findMatchingNested(component.bytes);
    if (!entry) {
      throw new Error(
        `no pre-registered nested component matches (bytes.length=${component.bytes.length}). Register it via configureHostJs({ nestedComponents: [...] }) before instantiating.`
      );
    }
    const getCoreModule = (name) => {
      const m = entry.coreModules[name];
      if (!m) {
        throw new Error(
          `nested component: no core module ${JSON.stringify(name)}. Known: ${Object.keys(entry.coreModules).join(", ")}.`
        );
      }
      return m;
    };
    const grantsWasi = this.grants.some(
      (g) => g.name === "wasi" || g.name === "wasi-p2" || g.name === "wasi-p2-pure"
    );
    const imports = grantsWasi && entry.wasiImports ? { ...entry.wasiImports } : {};
    const grantsBrowser = this.grants.some((g) => g.name.startsWith("browser:"));
    if (grantsBrowser && entry.browserImports) {
      Object.assign(imports, entry.browserImports);
    }
    const exports = entry.instantiate(
      getCoreModule,
      imports,
      // Sync jco instantiate expects a sync core instantiator.
      (module, importsObj) => new WebAssembly.Instance(module, importsObj)
    );
    return new ComponentInstance(exports);
  }
};
var ComponentInstance = class {
  constructor(exports) {
    this.exports = exports;
  }
  exports;
  getFunc(_store, name) {
    const fn = this.exports[name];
    if (typeof fn !== "function") return void 0;
    return new ComponentFunc(fn);
  }
};
var ComponentFunc = class {
  constructor(fn) {
    this.fn = fn;
  }
  fn;
  /**
   * Sync by design. Unwraps arena-encoded component-val args into
   * JS values (recursively for container types), invokes, then wraps
   * the result back into arena format. See `marshal.ts` for the full
   * unwrap/wrap contract and the type-inference caveats on the wrap
   * side.
   *
   * Function parameter count: for MVP we assume all incoming arena
   * entries are roots (no scratch after them). Real signatures with
   * multi-arg calls where some params are containers work fine —
   * jco always packs the roots first and puts container children
   * after. We just need to know how many roots there are, which
   * equals the number of JS params jco's exported wrapper expects
   * (== this.fn.length).
   */
  call(_store, args) {
    const paramCount = this.fn.length > 0 ? this.fn.length : args.length;
    const jsArgs = unwrapArgs(args, Math.min(paramCount, args.length));
    const result = this.fn(...jsArgs);
    if (result === void 0 || result === null) return [];
    return wrapResults([result]);
  }
};
function findMatchingNested(bytes) {
  for (const entry of _nestedComponents) {
    if (bytesEqual(entry.bytes, bytes)) return entry;
  }
  return void 0;
}
function bytesEqual(a, b) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}
var StubKvNamespace = class {
  get(_key) {
    throw new Error(
      "workers:kv methods require host:js@0.2.0 async support \u2014 deferred"
    );
  }
  put(_key, _value) {
    throw new Error(
      "workers:kv methods require host:js@0.2.0 async support \u2014 deferred"
    );
  }
  delete(_key) {
    throw new Error(
      "workers:kv methods require host:js@0.2.0 async support \u2014 deferred"
    );
  }
};
function makeWorkersStubImports() {
  return {
    "host:js/workers": {
      KvNamespace: StubKvNamespace,
      lookupKv: (_name) => void 0
    }
  };
}
function makeHostJsImports(options = {}) {
  return {
    "host:js/types": {},
    "host:js/engine": { Engine },
    "host:js/store": { Store },
    "host:js/component": {
      Component,
      ComponentLinker,
      ComponentInstance,
      ComponentFunc
    },
    "host:js/features": {
      // Returns a fresh array each call — the wasm side may call
      // multiple times during a single info::get_info(); we want
      // consistent-but-not-shared snapshots.
      listFeatures: () => [..._features]
    },
    "wasmos:host/timers": makeTimersImports(),
    "wasmos:host/http": makeHttpImports(options),
    ...makeWorkersStubImports()
  };
}
var _atomicsWaitOk;
function atomicsWaitAvailable() {
  if (_atomicsWaitOk !== void 0) return _atomicsWaitOk;
  if (typeof SharedArrayBuffer !== "function" || typeof Atomics === "undefined") {
    _atomicsWaitOk = false;
    return false;
  }
  try {
    const probe = new Int32Array(new SharedArrayBuffer(4));
    Atomics.wait(probe, 0, 1, 0);
    _atomicsWaitOk = true;
  } catch {
    _atomicsWaitOk = false;
  }
  return _atomicsWaitOk;
}
var _epochMs = (() => {
  if (typeof performance !== "undefined" && typeof performance.now === "function") {
    return performance.now();
  }
  return Date.now();
})();
function monotonicNowNanos() {
  const now = typeof performance !== "undefined" && typeof performance.now === "function" ? performance.now() : Date.now();
  const deltaMs = now - _epochMs;
  return BigInt(Math.max(0, Math.round(deltaMs * 1e6)));
}
function waitForNanos(nanos) {
  if (nanos <= 0n) return;
  if (!atomicsWaitAvailable()) {
    throw new Error(
      "wasmos:host/timers: sleep unsupported here \u2014 Atomics.wait on a SharedArrayBuffer is not available (needs Node, or a Worker with cross-origin isolation)"
    );
  }
  const millisBig = (nanos + 999999n) / 1000000n;
  const millis = Number(
    millisBig > BigInt(Number.MAX_SAFE_INTEGER) ? BigInt(Number.MAX_SAFE_INTEGER) : millisBig
  );
  const buf = new Int32Array(new SharedArrayBuffer(4));
  Atomics.wait(buf, 0, 0, millis);
}
function waitUntilNanos(deadline) {
  const now = monotonicNowNanos();
  if (deadline > now) waitForNanos(deadline - now);
}
function makeTimersImports() {
  return {
    waitForNanos,
    waitUntilNanos,
    monotonicNowNanos
  };
}
function httpFetchUnsupported(_req) {
  throw new Error(
    "wasmos:host/http: sync fetch unsupported here \u2014 the wasm\u2192JS boundary is sync but `fetch()` is async, so bridging requires a SharedArrayBuffer + worker-proxy pipeline. On Node, opt into the real impl from a worker via `enableHttpForNodeWorker()` in `@tegmentum/wasmos-host-js/node` (and install `runHttpNodeMainHandler(worker)` on the parent). In cross-origin-isolated browsers, opt in via `enableHttpForBrowserWorker()` / `runHttpBrowserFetchWorker()` in `@tegmentum/wasmos-host-js/browser`. Cloudflare Workers stay on this stub (no SharedArrayBuffer)."
  );
}
var _httpFetchImpl = httpFetchUnsupported;
function setHttpFetchImpl(impl) {
  _httpFetchImpl = impl ?? httpFetchUnsupported;
}
function httpFetch(req) {
  return _httpFetchImpl(req);
}
function makeHttpImports(options = {}) {
  const jspi = options.jspi;
  if (jspi) {
    const impl = typeof jspi === "function" ? jspi : defaultJspiFetch;
    return { fetch: impl };
  }
  return { fetch: httpFetch };
}
async function defaultJspiFetch(req) {
  const doFetch = globalThis.fetch;
  if (typeof doFetch !== "function") {
    throw new Error(
      "wasmos:host/http: JSPI default fetch requires globalThis.fetch; pass options.fetch to `enableHttpForJspi()` if the runtime lacks one."
    );
  }
  const headers = new Headers();
  for (const [name, value] of req.headers) {
    headers.append(name, new TextDecoder().decode(value));
  }
  const controller = new AbortController();
  let timeoutHandle;
  if (req.timeoutNs > 0n) {
    const ms = Number((req.timeoutNs + 999999n) / 1000000n);
    timeoutHandle = setTimeout(() => controller.abort(), ms);
  }
  try {
    const methodUpper = req.method.toUpperCase();
    const hasBody = req.body.length > 0 && methodUpper !== "GET" && methodUpper !== "HEAD";
    const res = await doFetch(req.url, {
      method: req.method,
      headers,
      body: hasBody ? req.body : void 0,
      signal: controller.signal
    });
    const bodyBuf = await res.arrayBuffer();
    const respHeaders = [];
    res.headers.forEach((value, name) => {
      respHeaders.push([name, new TextEncoder().encode(value)]);
    });
    return {
      status: res.status,
      headers: respHeaders,
      body: new Uint8Array(bodyBuf)
    };
  } finally {
    if (timeoutHandle !== void 0) clearTimeout(timeoutHandle);
  }
}

export {
  ACCEPTED_CAPS,
  isAcceptedCap,
  buildImportsFromCaps,
  unwrapArgs,
  wrapResults,
  configureHostJs,
  Engine,
  Store,
  Component,
  ComponentLinker,
  ComponentInstance,
  ComponentFunc,
  StubKvNamespace,
  makeWorkersStubImports,
  makeHostJsImports,
  makeTimersImports,
  setHttpFetchImpl,
  makeHttpImports
};
//# sourceMappingURL=chunk-R3WOJU56.js.map