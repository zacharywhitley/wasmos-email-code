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
} from "./chunk-3JQWMNR3.js";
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
  AllowAllPolicy,
  createCliPlugin,
  createClocksPlugin,
  createFilesystemPlugin,
  createIoPlugin,
  createRandomPlugin
} from "@wasmos/wasi-plugins";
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
function registerBundle(polyfill, bundle) {
  for (const plugin of bundle.plugins) {
    polyfill.registerPlugin(plugin);
  }
}
function buildDefaultPolyfill(mode) {
  const policy = mode === "dev" ? new AllowAllPolicy() : void 0;
  const polyfill = createPolyfill(policy ? { policy } : void 0);
  registerBundle(polyfill, createRandomPlugin());
  registerBundle(polyfill, createClocksPlugin());
  registerBundle(polyfill, createIoPlugin());
  registerBundle(polyfill, createCliPlugin());
  registerBundle(polyfill, createFilesystemPlugin());
  return polyfill;
}
async function buildFreshWasi(interfaces, polyfillOrMode = "dev") {
  if (interfaces.length === 0) return {};
  const p = typeof polyfillOrMode === "string" ? buildDefaultPolyfill(polyfillOrMode) : polyfillOrMode;
  const { imports: raw } = await p.forInterfaces([...interfaces]);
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

// src/browser-websocket-async.ts
function hasBrowserWebsocket() {
  try {
    return typeof globalThis.WebSocket === "function";
  } catch {
    return false;
  }
}
function classifyConnectError(err, url) {
  const msg = err instanceof Error ? err.message : String(err);
  const lower = msg.toLowerCase();
  if (lower.includes("invalid url") || lower.includes("malformed") || err instanceof SyntaxError && lower.includes("url")) {
    return { kind: "invalid-url" };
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
  if (lower.includes("unsupported") || lower.includes("scheme")) {
    return { kind: "unsupported", capability: msg };
  }
  return { kind: "network", message: msg };
}
function classifyCloseFailure(code, reason) {
  if (code === 1015) return { kind: "tls", message: reason };
  if (code === 1002 || code === 1003) return { kind: "handshake-failed", status: code };
  return { kind: "network", message: `close ${code}: ${reason}` };
}
function resolveWebsocket() {
  const g = globalThis;
  return g.WebSocket;
}
function websocketConnect(req) {
  return new Promise((resolve) => {
    try {
      const parsed = new URL(req.url);
      if (parsed.protocol !== "ws:" && parsed.protocol !== "wss:") {
        resolve({ ok: false, error: { kind: "invalid-url" } });
        return;
      }
    } catch {
      resolve({ ok: false, error: { kind: "invalid-url" } });
      return;
    }
    const Ctor = resolveWebsocket();
    if (!Ctor) {
      resolve({
        ok: false,
        error: { kind: "unsupported", capability: "WebSocket" }
      });
      return;
    }
    if (req.headers.length > 0) {
      console.debug(
        "[browser-websocket-async] custom headers dropped \u2014 browser WebSocket ctor ignores them; server-shaped hosts should implement this module themselves"
      );
    }
    let ws;
    try {
      const protocols = req.subprotocols.length > 0 ? Array.from(req.subprotocols) : void 0;
      ws = new Ctor(req.url, protocols);
      ws.binaryType = "arraybuffer";
    } catch (err) {
      resolve({ ok: false, error: classifyConnectError(err, req.url) });
      return;
    }
    let opened = false;
    let closeInfo;
    const inboundQueue = [];
    let inboundController;
    let inboundClosed = false;
    const conn = {
      close(code, reason) {
        if (ws.readyState === Ctor.OPEN) {
          ws.close(code ?? 1e3, reason ?? "");
        }
      },
      get closeInfo() {
        return closeInfo;
      }
    };
    const inbound = new ReadableStream({
      start(controller) {
        inboundController = controller;
        for (const frame of inboundQueue) controller.enqueue(frame);
        inboundQueue.length = 0;
        if (inboundClosed) controller.close();
      },
      cancel() {
        conn.close();
      }
    });
    const outbound = new WritableStream({
      write(frame) {
        if (ws.readyState !== Ctor.OPEN) {
          throw new Error("websocket: outbound write after close");
        }
        if (frame.kind === "text") {
          ws.send(frame.text);
        } else {
          const copy = new Uint8Array(frame.data.byteLength);
          copy.set(frame.data);
          ws.send(copy);
        }
      },
      close() {
        conn.close();
      },
      abort() {
        conn.close(1001, "aborted");
      }
    });
    ws.onopen = () => {
      opened = true;
      resolve({ ok: true, connection: conn, inbound, outbound });
    };
    ws.onmessage = (ev) => {
      let frame;
      if (typeof ev.data === "string") {
        frame = { kind: "text", text: ev.data };
      } else if (ev.data instanceof ArrayBuffer) {
        frame = { kind: "binary", data: new Uint8Array(ev.data.slice(0)) };
      } else if (ev.data instanceof Uint8Array) {
        frame = { kind: "binary", data: new Uint8Array(ev.data) };
      } else {
        try {
          const bytes = new Uint8Array(ev.data);
          frame = { kind: "binary", data: bytes };
        } catch {
          return;
        }
      }
      if (inboundController) {
        inboundController.enqueue(frame);
      } else {
        inboundQueue.push(frame);
      }
    };
    ws.onerror = (evOrErr) => {
      if (!opened) {
        resolve({ ok: false, error: classifyConnectError(evOrErr, req.url) });
      }
    };
    ws.onclose = (ev) => {
      closeInfo = { code: ev.code, reason: ev.reason };
      if (!opened) {
        resolve({
          ok: false,
          error: classifyCloseFailure(ev.code, ev.reason)
        });
        return;
      }
      if (inboundController) {
        inboundController.close();
      } else {
        inboundClosed = true;
      }
    };
  });
}

// src/cm-stream-bridge.ts
var StreamPump = class {
  #reader;
  /** Bytes stashed from a larger-than-`max` chunk. `undefined` when empty. */
  #residue;
  #closed = false;
  constructor(source) {
    this.#reader = source.getReader();
  }
  /**
   * Pull up to `max` bytes. Returns `{ done: false, value }` while
   * there is data left, `{ done: true, value: new Uint8Array(0) }`
   * once the underlying stream closes.
   */
  async read(max) {
    if (max <= 0) {
      throw new RangeError("StreamPump.read: max must be positive");
    }
    if (this.#residue) {
      return { done: false, value: this.#takeFromResidue(max) };
    }
    if (this.#closed) return { done: true, value: new Uint8Array(0) };
    const { done, value } = await this.#reader.read();
    if (done) {
      this.#closed = true;
      return { done: true, value: new Uint8Array(0) };
    }
    if (!value || value.byteLength === 0) {
      return { done: false, value: new Uint8Array(0) };
    }
    if (value.byteLength <= max) {
      return { done: false, value };
    }
    this.#residue = value;
    return { done: false, value: this.#takeFromResidue(max) };
  }
  /**
   * Cancel the underlying reader. Idempotent; subsequent `read()`
   * calls return `{ done: true }`.
   */
  async cancel(reason) {
    if (this.#closed) return;
    this.#closed = true;
    this.#residue = void 0;
    try {
      await this.#reader.cancel(reason);
    } finally {
      this.#reader.releaseLock();
    }
  }
  #takeFromResidue(max) {
    const residue = this.#residue;
    if (residue.byteLength <= max) {
      this.#residue = void 0;
      return residue;
    }
    const chunk = residue.subarray(0, max);
    this.#residue = residue.subarray(max);
    return chunk;
  }
};
var StreamSink = class {
  #writer;
  #closed = false;
  constructor(dest) {
    this.#writer = dest.getWriter();
  }
  async write(chunk) {
    if (this.#closed) {
      throw new Error("StreamSink.write: sink already closed");
    }
    await this.#writer.write(chunk);
  }
  async close() {
    if (this.#closed) return;
    this.#closed = true;
    try {
      await this.#writer.close();
    } finally {
      this.#writer.releaseLock();
    }
  }
  async abort(reason) {
    if (this.#closed) return;
    this.#closed = true;
    try {
      await this.#writer.abort(reason);
    } finally {
      this.#writer.releaseLock();
    }
  }
};
function asyncIterableToReadableStream(iterable) {
  const iter = iterable[Symbol.asyncIterator]();
  return new ReadableStream({
    async pull(controller) {
      const { done, value } = await iter.next();
      if (done) {
        controller.close();
      } else {
        controller.enqueue(value);
      }
    },
    async cancel(reason) {
      if (typeof iter.return === "function") {
        try {
          await iter.return(reason);
        } catch {
        }
      }
    }
  });
}
function readableStreamToAsyncIterable(stream) {
  return {
    [Symbol.asyncIterator]() {
      const reader = stream.getReader();
      let finished = false;
      return {
        async next() {
          if (finished) return { done: true, value: void 0 };
          const { done, value } = await reader.read();
          if (done) {
            finished = true;
            reader.releaseLock();
            return { done: true, value: void 0 };
          }
          return { done: false, value };
        },
        async return() {
          if (!finished) {
            finished = true;
            try {
              await reader.cancel();
            } finally {
              reader.releaseLock();
            }
          }
          return { done: true, value: void 0 };
        }
      };
    }
  };
}

// src/fetch-async-wire.ts
function methodFromWit(m) {
  if (m.tag === "other") return { kind: "other", name: m.val };
  return { kind: m.tag };
}
function errorToWit(e) {
  switch (e.kind) {
    case "network":
      return { tag: "network", val: e.message };
    case "dns":
      return { tag: "dns", val: e.host };
    case "tls":
      return { tag: "tls", val: e.message };
    case "timeout":
      return { tag: "timeout" };
    case "aborted":
      return { tag: "aborted" };
    case "body-too-large":
      return { tag: "body-too-large", val: e.cap };
    case "headers-too-large":
      return { tag: "headers-too-large", val: e.message };
    case "invalid-url":
      return { tag: "invalid-url" };
    case "unsupported":
      return { tag: "unsupported", val: e.capability };
  }
}
function headersToWit(hs) {
  return hs.map((h) => ({ name: h.name, value: h.value }));
}
function headToWit(h) {
  return { status: h.status, headers: headersToWit(h.headers) };
}
var WireInFlight = class {
  #resultPromise;
  #outboundChunks = [];
  #outboundClosed = false;
  #resolveOutboundClosed;
  #outboundClosedPromise;
  #resolvedHead;
  #resolvedError;
  #inboundStream;
  #dropped = false;
  constructor(req) {
    this.#outboundClosedPromise = new Promise((r) => {
      this.#resolveOutboundClosed = r;
    });
    const chunks = this.#outboundChunks;
    const closedPromise = this.#outboundClosedPromise;
    const bodyStream = new ReadableStream({
      async pull(controller) {
        await closedPromise;
        for (const c of chunks) controller.enqueue(c);
        controller.close();
      }
    });
    const nativeReq = {
      method: methodFromWit(req.method),
      url: req.url,
      headers: req.headers.slice(),
      body: bodyStream,
      timeoutNs: req.timeoutNs
    };
    if (nativeReq.method.kind === "get" || nativeReq.method.kind === "head") {
      this.#outboundClosed = true;
      this.#resolveOutboundClosed();
    }
    this.#resultPromise = fetchAsyncSend(nativeReq).then((res) => {
      if (res.ok) {
        this.#resolvedHead = headToWit(res.head);
        this.#inboundStream = res.body;
      } else {
        this.#resolvedError = errorToWit(res.error);
      }
      return res;
    });
  }
  head() {
    return this.#resolvedHead;
  }
  error() {
    return this.#resolvedError;
  }
  inbound() {
    const promise = this.#resultPromise;
    return {
      [Symbol.asyncIterator]() {
        let started = false;
        let inner;
        let residue;
        let residueIdx = 0;
        return {
          async next() {
            if (!started) {
              started = true;
              const res = await promise;
              if (!res.ok) {
                return { done: true, value: void 0 };
              }
              inner = readableStreamToAsyncIterable(res.body)[Symbol.asyncIterator]();
            }
            for (; ; ) {
              if (residue && residueIdx < residue.byteLength) {
                const byte = residue[residueIdx];
                residueIdx++;
                return { done: false, value: byte };
              }
              residue = void 0;
              residueIdx = 0;
              const { done, value } = await inner.next();
              if (done) return { done: true, value: void 0 };
              if (!value || value.byteLength === 0) continue;
              residue = value;
            }
          },
          async return() {
            if (inner?.return) await inner.return();
            return { done: true, value: void 0 };
          }
        };
      }
    };
  }
  /**
   * Return an AsyncIterable that, when iterated, pushes any yielded
   * bytes as chunks into the outbound WritableStream and then
   * closes it. This is the direction wit-js-bindgen calls when the
   * component writes to its outbound body — the generator drives
   * the iterator and we sink the bytes.
   */
  outbound() {
    return {
      [Symbol.asyncIterator]() {
        return {
          async next() {
            return { done: true, value: void 0 };
          }
        };
      }
    };
  }
  /** Called by wire glue to sink an outbound byte from the guest. */
  async pushOutboundByte(byte) {
    if (this.#dropped) throw new Error("in-flight: dropped");
    if (this.#outboundClosed) throw new Error("in-flight: outbound closed");
    this.#outboundChunks.push(new Uint8Array([byte & 255]));
  }
  /** Called by wire glue to close the outbound stream. */
  async closeOutbound() {
    if (this.#dropped || this.#outboundClosed) return;
    this.#outboundClosed = true;
    this.#resolveOutboundClosed();
  }
  drop() {
    if (this.#dropped) return;
    this.#dropped = true;
    if (!this.#outboundClosed) {
      this.#outboundClosed = true;
      this.#resolveOutboundClosed();
    }
    if (this.#inboundStream) {
      this.#inboundStream.cancel().catch(() => void 0);
    }
  }
  [Symbol.dispose]() {
    this.drop();
  }
  /**
   * Await the underlying fetch. Not on the WIT surface — exposed so
   * tests + host glue can synchronise on completion without polling
   * `head()` / `error()`. Real callers observe completion by driving
   * `inbound()` to EOF and then reading `head()` or `error()`.
   */
  async awaitCompletion() {
    return this.#resultPromise;
  }
};
function makeFetchAsyncWireImpl() {
  return {
    // wit-js-bindgen constructors that come from `sendOpen` never
    // use the raw `new InFlight()` path — but exposing something
    // keeps the shape TypeScript-happy.
    InFlight: class UnusedInFlight {
      error() {
        return void 0;
      }
      head() {
        return void 0;
      }
      async *inbound() {
      }
      async *outbound() {
      }
      drop() {
      }
      [Symbol.dispose]() {
      }
    },
    sendOpen(req) {
      return new WireInFlight(req);
    }
  };
}

// src/websocket-async-wire.ts
function frameToWit(f) {
  if (f.kind === "text") return { tag: "text", val: f.text };
  return { tag: "binary", val: Array.from(f.data) };
}
function frameFromWit(f) {
  if (f.tag === "text") return { kind: "text", text: f.val };
  return { kind: "binary", data: Uint8Array.from(f.val) };
}
function errorToWit2(e) {
  switch (e.kind) {
    case "handshake-failed":
      return { tag: "handshake-failed", val: e.status };
    case "dns":
      return { tag: "dns", val: e.host };
    case "tls":
      return { tag: "tls", val: e.message };
    case "subprotocol-mismatch":
      return { tag: "subprotocol-mismatch", val: e.serverChose };
    case "invalid-url":
      return { tag: "invalid-url" };
    case "unsupported":
      return { tag: "unsupported", val: e.capability };
    case "network":
      return { tag: "network", val: e.message };
  }
}
var WireConnection = class {
  #resultPromise;
  #resolvedConnection;
  #inboundStream;
  #outboundStream;
  #resolvedError;
  #closeInfoCached;
  #dropped = false;
  constructor(req) {
    this.#resultPromise = websocketConnect(req).then((res) => {
      if (res.ok) {
        this.#resolvedConnection = res.connection;
        this.#inboundStream = res.inbound;
        this.#outboundStream = res.outbound;
      } else {
        this.#resolvedError = errorToWit2(res.error);
      }
      return res;
    });
  }
  async *inbound() {
    const res = await this.#resultPromise;
    if (!res.ok) return;
    const reader = res.inbound.getReader();
    try {
      for (; ; ) {
        const { done, value } = await reader.read();
        if (done) break;
        yield frameToWit(value);
      }
    } finally {
      reader.releaseLock();
      const info = this.#resolvedConnection?.closeInfo;
      if (info) this.#closeInfoCached = { code: info.code, reason: info.reason };
    }
  }
  outbound() {
    return {
      [Symbol.asyncIterator]() {
        return {
          async next() {
            return { done: true, value: void 0 };
          }
        };
      }
    };
  }
  /** Called by wire glue to write one outbound frame from the guest. */
  async pushOutboundFrame(frame) {
    if (this.#dropped) throw new Error("connection: dropped");
    const res = await this.#resultPromise;
    if (!res.ok) throw new Error("connection: handshake failed");
    const writer = res.outbound.getWriter();
    try {
      await writer.write(frameFromWit(frame));
    } finally {
      writer.releaseLock();
    }
  }
  /** Called by wire glue to close the outbound stream (graceful shutdown). */
  async closeOutbound() {
    if (this.#dropped) return;
    const res = await this.#resultPromise;
    if (!res.ok) return;
    const writer = res.outbound.getWriter();
    try {
      await writer.close();
    } catch {
    } finally {
      writer.releaseLock();
    }
  }
  close(code, reason) {
    if (this.#dropped) return;
    void this.#resultPromise.then((res) => {
      if (res.ok) res.connection.close(code, reason);
    });
  }
  closeInfo() {
    if (this.#closeInfoCached) return this.#closeInfoCached;
    const info = this.#resolvedConnection?.closeInfo;
    if (!info) return void 0;
    this.#closeInfoCached = { code: info.code, reason: info.reason };
    return this.#closeInfoCached;
  }
  drop() {
    if (this.#dropped) return;
    this.#dropped = true;
    if (this.#inboundStream) {
      this.#inboundStream.cancel().catch(() => void 0);
    }
    if (this.#outboundStream) {
      this.#outboundStream.abort().catch(() => void 0);
    }
    if (this.#resolvedConnection) {
      this.#resolvedConnection.close();
    }
  }
  [Symbol.dispose]() {
    this.drop();
  }
  /** Non-WIT helper — resolve when the connection handshake settles. */
  awaitCompletion() {
    return this.#resultPromise;
  }
  /** Non-WIT helper — returns the error tag once the handshake fails. */
  error() {
    return this.#resolvedError;
  }
};
function isValidWsUrl(url) {
  try {
    const u = new URL(url);
    return u.protocol === "ws:" || u.protocol === "wss:";
  } catch {
    return false;
  }
}
function makeWebsocketAsyncWireImpl() {
  return {
    // Never constructed directly by the generated adapter (WireConnection
    // is returned from `connect` instead); exposed for shape only.
    Connection: class UnusedConnection {
      // eslint-disable-next-line require-yield
      async *inbound() {
      }
      // eslint-disable-next-line require-yield
      async *outbound() {
      }
      close() {
      }
      closeInfo() {
        return void 0;
      }
      drop() {
      }
      [Symbol.dispose]() {
      }
    },
    connect(url, subprotocols, headers) {
      if (!isValidWsUrl(url)) return { tag: "err", val: { tag: "invalid-url" } };
      const req = {
        url,
        subprotocols,
        headers: headers.map((h) => ({ name: h.name, value: h.value }))
      };
      return { tag: "ok", val: new WireConnection(req) };
    }
  };
}

// src/tagged-wire-codec.ts
var TAG_BOOL = 0;
var TAG_S8 = 1;
var TAG_U8 = 2;
var TAG_S16 = 3;
var TAG_U16 = 4;
var TAG_S32 = 5;
var TAG_U32 = 6;
var TAG_S64 = 7;
var TAG_U64 = 8;
var TAG_STRING = 12;
var TAG_LIST = 13;
var TAG_RECORD = 14;
var TAG_TUPLE = 15;
var TAG_VARIANT = 16;
var TAG_OPTION = 17;
var TAG_RESULT = 18;
var TAG_ENUM = 20;
var TAG_OWN = 21;
var TAG_BORROW = 22;
var TAG_STREAM = 23;
function readU8(c) {
  const v = c.bytes[c.pos++];
  return v ?? 0;
}
function readU16(c) {
  const v = c.view.getUint16(c.pos, true);
  c.pos += 2;
  return v;
}
function readU32(c) {
  const v = c.view.getUint32(c.pos, true);
  c.pos += 4;
  return v;
}
function readU64(c) {
  const v = c.view.getBigUint64(c.pos, true);
  c.pos += 8;
  return v;
}
function readString(c) {
  const len = readU32(c);
  const s = new TextDecoder().decode(c.bytes.subarray(c.pos, c.pos + len));
  c.pos += len;
  return s;
}
function readValue(c) {
  const tag = readU32(c);
  switch (tag) {
    case TAG_BOOL:
      return { kind: "bool", val: readU8(c) === 1 };
    case TAG_U8:
      return { kind: "u8", val: readU8(c) };
    case TAG_U16:
      return { kind: "u16", val: readU16(c) };
    case TAG_U32:
      return { kind: "u32", val: readU32(c) };
    case TAG_U64:
      return { kind: "u64", val: readU64(c) };
    case TAG_STRING:
      return { kind: "string", val: readString(c) };
    case TAG_LIST: {
      const count = readU32(c);
      const items = [];
      for (let i = 0; i < count; i++) items.push(readValue(c));
      return { kind: "list", items };
    }
    case TAG_RECORD: {
      const count = readU32(c);
      const fields = {};
      for (let i = 0; i < count; i++) {
        const name = readString(c);
        fields[name] = readValue(c);
      }
      return { kind: "record", fields };
    }
    case TAG_VARIANT: {
      const caseIndex = readU32(c);
      const caseName = readString(c);
      const hasPayload = readU8(c);
      const payload = hasPayload === 1 ? readValue(c) : void 0;
      return { kind: "variant", caseIndex, caseName, payload };
    }
    case TAG_OPTION: {
      const hasPayload = readU8(c);
      const payload = hasPayload === 1 ? readValue(c) : void 0;
      return { kind: "option", payload };
    }
    case TAG_RESULT: {
      const isOk = readU8(c) === 1;
      const hasPayload = readU8(c);
      const payload = hasPayload === 1 ? readValue(c) : void 0;
      return { kind: "result", ok: isOk, payload };
    }
    case TAG_ENUM: {
      const caseIndex = readU32(c);
      const caseName = readString(c);
      return { kind: "enum", caseIndex, caseName };
    }
    case TAG_OWN:
      return { kind: "own", handle: readU32(c) };
    case TAG_BORROW:
      return { kind: "borrow", handle: readU32(c) };
    case TAG_STREAM:
      return { kind: "stream", handle: readU32(c) };
    default:
      throw new Error(`tagged-wire-codec: unsupported tag ${tag} at pos ${c.pos - 4}`);
  }
}
function decodeFrame(frame) {
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  const c = { view, bytes: frame, pos: 0 };
  readU32(c);
  const count = readU32(c);
  const out = [];
  for (let i = 0; i < count; i++) out.push(readValue(c));
  return out;
}
var Writer = class {
  chunks = [];
  u8(v) {
    this.chunks.push(v & 255);
  }
  u16(v) {
    this.chunks.push(v & 255, v >> 8 & 255);
  }
  u32(v) {
    this.chunks.push(v & 255, v >> 8 & 255, v >> 16 & 255, v >> 24 & 255);
  }
  u64(v) {
    for (let i = 0; i < 8; i++) {
      this.chunks.push(Number(v >> BigInt(i * 8) & BigInt(255)));
    }
  }
  bytes(b) {
    for (let i = 0; i < b.length; i++) this.chunks.push(b[i]);
  }
  string(s) {
    const bytes = new TextEncoder().encode(s);
    this.u32(bytes.length);
    this.bytes(bytes);
  }
  toArray() {
    return new Uint8Array(this.chunks);
  }
};
function encodeValue(w, v) {
  switch (v.kind) {
    case "bool":
      w.u32(TAG_BOOL);
      w.u8(v.val ? 1 : 0);
      break;
    case "u8":
      w.u32(TAG_U8);
      w.u8(v.val);
      break;
    case "u16":
      w.u32(TAG_U16);
      w.u16(v.val);
      break;
    case "u32":
      w.u32(TAG_U32);
      w.u32(v.val);
      break;
    case "u64":
      w.u32(TAG_U64);
      w.u64(v.val);
      break;
    case "string":
      w.u32(TAG_STRING);
      w.string(v.val);
      break;
    case "list":
      w.u32(TAG_LIST);
      w.u32(v.items.length);
      for (const item of v.items) encodeValue(w, item);
      break;
    case "record": {
      const entries = Object.entries(v.fields);
      w.u32(TAG_RECORD);
      w.u32(entries.length);
      for (const [name, val] of entries) {
        w.string(name);
        encodeValue(w, val);
      }
      break;
    }
    case "variant":
      w.u32(TAG_VARIANT);
      w.u32(v.caseIndex);
      w.string(v.caseName);
      if (v.payload !== void 0) {
        w.u8(1);
        encodeValue(w, v.payload);
      } else {
        w.u8(0);
      }
      break;
    case "option":
      w.u32(TAG_OPTION);
      if (v.payload !== void 0) {
        w.u8(1);
        encodeValue(w, v.payload);
      } else {
        w.u8(0);
      }
      break;
    case "result":
      w.u32(TAG_RESULT);
      w.u8(v.ok ? 1 : 0);
      if (v.payload !== void 0) {
        w.u8(1);
        encodeValue(w, v.payload);
      } else {
        w.u8(0);
      }
      break;
    case "enum":
      w.u32(TAG_ENUM);
      w.u32(v.caseIndex);
      w.string(v.caseName);
      break;
    case "own":
      w.u32(TAG_OWN);
      w.u32(v.handle);
      break;
    case "borrow":
      w.u32(TAG_BORROW);
      w.u32(v.handle);
      break;
    case "stream":
      w.u32(TAG_STREAM);
      w.u32(v.handle);
      break;
  }
}
function encodeFrame(values) {
  const w = new Writer();
  for (const v of values) encodeValue(w, v);
  const body = w.toArray();
  const total = 8 + body.byteLength;
  const out = new Uint8Array(total);
  const dv = new DataView(out.buffer);
  dv.setUint32(0, total, true);
  dv.setUint32(4, values.length, true);
  out.set(body, 8);
  return out;
}
function emptyFrame() {
  return encodeFrame([]);
}

// src/runtime-guest-router-fetch.ts
function decodeMethod(v) {
  if (v.kind !== "variant") throw new Error(`decodeMethod: expected variant, got ${v.kind}`);
  const name = v.caseName;
  if (name === "other") {
    if (!v.payload || v.payload.kind !== "string") {
      throw new Error("decodeMethod: other-arm missing string payload");
    }
    return { kind: "other", name: v.payload.val };
  }
  return { kind: name };
}
function decodeRequestHead(v) {
  if (v.kind !== "record") throw new Error(`decodeRequestHead: expected record, got ${v.kind}`);
  const f = v.fields;
  if (!f.method) throw new Error("decodeRequestHead: missing `method` field");
  const method = decodeMethod(f.method);
  const url = f.url?.kind === "string" ? f.url.val : "";
  const headers = [];
  if (f.headers?.kind === "list") {
    for (const h of f.headers.items) {
      if (h.kind !== "record") continue;
      const name = h.fields.name?.kind === "string" ? h.fields.name.val : "";
      const value = h.fields.value?.kind === "string" ? h.fields.value.val : "";
      headers.push({ name, value });
    }
  }
  const timeoutNs = f["timeout-ns"]?.kind === "option" && f["timeout-ns"].payload?.kind === "u64" ? f["timeout-ns"].payload.val : void 0;
  return {
    method,
    url,
    headers,
    body: new ReadableStream({
      start(c) {
        c.close();
      }
    }),
    timeoutNs
  };
}
function encodeErrorValue(e) {
  switch (e.kind) {
    case "network":
      return { kind: "variant", caseIndex: 0, caseName: "network", payload: { kind: "string", val: e.message } };
    case "dns":
      return { kind: "variant", caseIndex: 1, caseName: "dns", payload: { kind: "string", val: e.host } };
    case "tls":
      return { kind: "variant", caseIndex: 2, caseName: "tls", payload: { kind: "string", val: e.message } };
    case "timeout":
      return { kind: "variant", caseIndex: 3, caseName: "timeout" };
    case "aborted":
      return { kind: "variant", caseIndex: 4, caseName: "aborted" };
    case "body-too-large":
      return {
        kind: "variant",
        caseIndex: 5,
        caseName: "body-too-large",
        payload: e.cap !== void 0 ? { kind: "option", payload: { kind: "u64", val: e.cap } } : { kind: "option" }
      };
    case "headers-too-large":
      return { kind: "variant", caseIndex: 6, caseName: "headers-too-large", payload: { kind: "string", val: e.message } };
    case "invalid-url":
      return { kind: "variant", caseIndex: 7, caseName: "invalid-url" };
    case "unsupported":
      return { kind: "variant", caseIndex: 8, caseName: "unsupported", payload: { kind: "string", val: e.capability } };
  }
}
function encodeHeadValue(status, headers) {
  return {
    kind: "record",
    fields: {
      status: { kind: "u16", val: status },
      headers: {
        kind: "list",
        items: headers.map((h) => ({
          kind: "record",
          fields: {
            name: { kind: "string", val: h.name },
            value: { kind: "string", val: h.value }
          }
        }))
      }
    }
  };
}
function makeFetchAsyncTaggedWireRouter(config) {
  const inFlight = /* @__PURE__ */ new Map();
  let nextHandle = 1;
  const map = config.funcIdxMap;
  const streams = config.streams;
  const pumps = [];
  const router = ((funcIdx, args) => {
    const method = map[funcIdx];
    if (!method) {
      throw new Error(
        `fetch-async router: no mapping for funcIdx ${funcIdx} \u2014 extend the funcIdxMap`
      );
    }
    switch (method) {
      case "send-open": {
        const values = decodeFrame(args);
        if (values.length !== 1) throw new Error(`send-open: expected 1 arg, got ${values.length}`);
        const reqBase = decodeRequestHead(values[0]);
        const handle = nextHandle++;
        const state = {
          promise: void 0,
          settled: false,
          result: void 0,
          outboundReaderHandle: void 0,
          outboundWriterHandle: void 0
        };
        let req = reqBase;
        const wantsBody = reqBase.method.kind !== "get" && reqBase.method.kind !== "head";
        if (wantsBody && streams && typeof streams.readItemsFrame === "function" && typeof streams.isClosed === "function") {
          const pair = streams.newPair();
          state.outboundWriterHandle = pair.writerHandle;
          state.outboundReaderHandle = pair.readerHandle;
          const reader = pair.readerHandle;
          const readItemsFrame = streams.readItemsFrame;
          const isClosed = streams.isClosed;
          const body = new ReadableStream({
            async pull(controller) {
              for (; ; ) {
                const frame = readItemsFrame(reader, 4096);
                const items = decodeFrame(frame);
                if (items.length > 0) {
                  const buf = new Uint8Array(items.length);
                  for (let i = 0; i < items.length; i++) {
                    const it = items[i];
                    buf[i] = it.kind === "u8" ? it.val & 255 : 0;
                  }
                  controller.enqueue(buf);
                  return;
                }
                if (isClosed(reader)) {
                  controller.close();
                  return;
                }
                await new Promise((r) => queueMicrotask(() => r(void 0)));
              }
            }
          });
          req = { ...reqBase, body };
        }
        const promise = fetchAsyncSend(req);
        state.promise = promise;
        inFlight.set(handle, state);
        void promise.then((r) => {
          state.result = r;
          state.settled = true;
        });
        return encodeFrame([{ kind: "own", handle }]);
      }
      case "[method]in-flight.error": {
        const values = decodeFrame(args);
        const handle = extractHandleArg(values, "error");
        const state = inFlight.get(handle);
        if (!state || !state.settled || !state.result || state.result.ok) {
          return encodeFrame([{ kind: "option" }]);
        }
        return encodeFrame([{ kind: "option", payload: encodeErrorValue(state.result.error) }]);
      }
      case "[method]in-flight.head": {
        const values = decodeFrame(args);
        const handle = extractHandleArg(values, "head");
        const state = inFlight.get(handle);
        if (!state || !state.settled || !state.result || !state.result.ok) {
          return encodeFrame([{ kind: "option" }]);
        }
        const head = state.result.head;
        return encodeFrame([
          { kind: "option", payload: encodeHeadValue(head.status, head.headers) }
        ]);
      }
      case "[method]in-flight.inbound": {
        if (!streams) return encodeFrame([{ kind: "stream", handle: 0 }]);
        const values = decodeFrame(args);
        const handle = extractHandleArg(values, "inbound");
        const state = inFlight.get(handle);
        const { writerHandle, readerHandle } = streams.newPair();
        const pump = (async () => {
          if (!state) {
            streams.closeWriter(writerHandle);
            return;
          }
          const res = await state.promise;
          if (!res.ok) {
            streams.closeWriter(writerHandle);
            return;
          }
          const reader = res.body.getReader();
          try {
            for (; ; ) {
              const { done, value } = await reader.read();
              if (done) break;
              if (value && value.byteLength > 0) {
                streams.writeBytes(writerHandle, value);
              }
            }
          } catch {
          } finally {
            reader.releaseLock();
            streams.closeWriter(writerHandle);
          }
        })();
        pumps.push(pump);
        return encodeFrame([{ kind: "stream", handle: readerHandle }]);
      }
      case "[method]in-flight.outbound": {
        if (!streams) return encodeFrame([{ kind: "stream", handle: 0 }]);
        const values = decodeFrame(args);
        const handle = extractHandleArg(values, "outbound");
        const state = inFlight.get(handle);
        if (state?.outboundWriterHandle !== void 0) {
          return encodeFrame([{ kind: "stream", handle: state.outboundWriterHandle }]);
        }
        const { writerHandle, readerHandle } = streams.newPair();
        if (state) {
          state.outboundWriterHandle = writerHandle;
          state.outboundReaderHandle = readerHandle;
        }
        return encodeFrame([{ kind: "stream", handle: writerHandle }]);
      }
      case "[resource-drop]in-flight": {
        const values = decodeFrame(args);
        const first = values[0];
        if (first && first.kind === "own") {
          inFlight.delete(first.handle);
        }
        return emptyFrame();
      }
    }
  });
  router.awaitAll = async () => {
    await Promise.all([...inFlight.values()].map((s) => s.promise.catch(() => void 0)));
    await Promise.all(pumps.map((p) => p.catch(() => void 0)));
  };
  router.liveHandles = () => inFlight.size;
  router.outboundReaderHandle = (h) => inFlight.get(h)?.outboundReaderHandle;
  return router;
}
function extractHandleArg(values, _method) {
  const v = values[0];
  if (v && (v.kind === "own" || v.kind === "borrow")) return v.handle;
  if (v && v.kind === "u32") return v.val;
  return 0;
}

// src/runtime-guest-router-websocket.ts
function frameToWireValue(f) {
  if (f.kind === "text") {
    return {
      kind: "variant",
      caseIndex: 0,
      caseName: "text",
      payload: { kind: "string", val: f.text }
    };
  }
  return {
    kind: "variant",
    caseIndex: 1,
    caseName: "binary",
    payload: {
      kind: "list",
      items: Array.from(f.data).map((b) => ({ kind: "u8", val: b }))
    }
  };
}
function encodeConnectError(e) {
  switch (e.kind) {
    case "handshake-failed":
      return { kind: "variant", caseIndex: 0, caseName: "handshake-failed", payload: { kind: "u16", val: e.status } };
    case "dns":
      return { kind: "variant", caseIndex: 1, caseName: "dns", payload: { kind: "string", val: e.host } };
    case "tls":
      return { kind: "variant", caseIndex: 2, caseName: "tls", payload: { kind: "string", val: e.message } };
    case "subprotocol-mismatch":
      return { kind: "variant", caseIndex: 3, caseName: "subprotocol-mismatch", payload: { kind: "string", val: e.serverChose } };
    case "invalid-url":
      return { kind: "variant", caseIndex: 4, caseName: "invalid-url" };
    case "unsupported":
      return { kind: "variant", caseIndex: 5, caseName: "unsupported", payload: { kind: "string", val: e.capability } };
    case "network":
      return { kind: "variant", caseIndex: 6, caseName: "network", payload: { kind: "string", val: e.message } };
  }
}
function encodeCloseInfo(code, reason) {
  return {
    kind: "record",
    fields: {
      code: { kind: "u16", val: code },
      reason: { kind: "string", val: reason }
    }
  };
}
function decodeConnectArgs(args) {
  const values = decodeFrame(args);
  const url = values[0]?.kind === "string" ? values[0].val : "";
  const subprotocols = [];
  if (values[1]?.kind === "list") {
    for (const s of values[1].items) if (s.kind === "string") subprotocols.push(s.val);
  }
  const headers = [];
  if (values[2]?.kind === "list") {
    for (const h of values[2].items) {
      if (h.kind !== "record") continue;
      const name = h.fields.name?.kind === "string" ? h.fields.name.val : "";
      const value = h.fields.value?.kind === "string" ? h.fields.value.val : "";
      headers.push({ name, value });
    }
  }
  return { url, subprotocols, headers };
}
function extractHandleArg2(values) {
  const v = values[0];
  if (v && (v.kind === "own" || v.kind === "borrow")) return v.handle;
  if (v && v.kind === "u32") return v.val;
  return 0;
}
function makeWebsocketAsyncTaggedWireRouter(config) {
  const conns = /* @__PURE__ */ new Map();
  let nextHandle = 1;
  const map = config.funcIdxMap;
  const streams = config.streams;
  const pumps = [];
  const router = ((funcIdx, args) => {
    const method = map[funcIdx];
    if (!method) {
      throw new Error(
        `websocket-async router: no mapping for funcIdx ${funcIdx} \u2014 extend the funcIdxMap`
      );
    }
    switch (method) {
      case "connect": {
        const { url, subprotocols, headers } = decodeConnectArgs(args);
        const promise = websocketConnect({ url, subprotocols, headers });
        const handle = nextHandle++;
        const state = {
          promise,
          settled: false,
          result: void 0,
          connection: void 0,
          outboundReaderHandle: void 0,
          outboundWriterHandle: void 0
        };
        conns.set(handle, state);
        void promise.then((r) => {
          state.result = r;
          state.settled = true;
          if (r.ok) state.connection = r.connection;
        });
        return encodeFrame([{ kind: "result", ok: true, payload: { kind: "own", handle } }]);
      }
      case "[method]connection.close": {
        const values = decodeFrame(args);
        const handle = extractHandleArg2(values);
        let code;
        let reason;
        if (values[1]?.kind === "option" && values[1].payload?.kind === "u16") {
          code = values[1].payload.val;
        }
        if (values[2]?.kind === "option" && values[2].payload?.kind === "string") {
          reason = values[2].payload.val;
        }
        const state = conns.get(handle);
        if (state?.connection) state.connection.close(code, reason);
        return emptyFrame();
      }
      case "[method]connection.close-info": {
        const values = decodeFrame(args);
        const handle = extractHandleArg2(values);
        const state = conns.get(handle);
        const info = state?.connection?.closeInfo;
        if (!info) return encodeFrame([{ kind: "option" }]);
        return encodeFrame([
          { kind: "option", payload: encodeCloseInfo(info.code, info.reason) }
        ]);
      }
      case "[method]connection.inbound": {
        if (!streams) return encodeFrame([{ kind: "stream", handle: 0 }]);
        const values = decodeFrame(args);
        const h = extractHandleArg2(values);
        const state = conns.get(h);
        const { writerHandle, readerHandle } = streams.newPair();
        const pump = (async () => {
          if (!state) {
            streams.closeWriter(writerHandle);
            return;
          }
          const res = await state.promise;
          if (!res.ok) {
            streams.closeWriter(writerHandle);
            return;
          }
          const reader = res.inbound.getReader();
          try {
            for (; ; ) {
              const { done, value } = await reader.read();
              if (done) break;
              if (!value) continue;
              const frameWire = value.kind === "text" ? frameToWireValue({ kind: "text", text: value.text }) : frameToWireValue({ kind: "binary", data: value.data });
              streams.writeItems(writerHandle, encodeFrame([frameWire]));
            }
          } catch {
          } finally {
            reader.releaseLock();
            streams.closeWriter(writerHandle);
          }
        })();
        pumps.push(pump);
        return encodeFrame([{ kind: "stream", handle: readerHandle }]);
      }
      case "[method]connection.outbound": {
        if (!streams) return encodeFrame([{ kind: "stream", handle: 0 }]);
        const values = decodeFrame(args);
        const h = extractHandleArg2(values);
        const state = conns.get(h);
        if (state?.outboundWriterHandle !== void 0) {
          return encodeFrame([{ kind: "stream", handle: state.outboundWriterHandle }]);
        }
        const { writerHandle, readerHandle } = streams.newPair();
        if (state) {
          state.outboundWriterHandle = writerHandle;
          state.outboundReaderHandle = readerHandle;
        }
        const readItemsFrame = streams.readItemsFrame;
        const isClosed = streams.isClosed;
        if (state && typeof readItemsFrame === "function" && typeof isClosed === "function") {
          const pump = (async () => {
            const res = await state.promise;
            if (!res.ok) return;
            const writer = res.outbound.getWriter();
            try {
              for (; ; ) {
                const frame = readItemsFrame(readerHandle, 64);
                const items = decodeFrame(frame);
                for (const it of items) {
                  if (it.kind !== "variant" || !it.payload) continue;
                  if (it.caseName === "text" && it.payload.kind === "string") {
                    await writer.write({ kind: "text", text: it.payload.val });
                  } else if (it.caseName === "binary" && it.payload.kind === "list") {
                    const bytes = new Uint8Array(it.payload.items.length);
                    for (let i = 0; i < it.payload.items.length; i++) {
                      const el = it.payload.items[i];
                      bytes[i] = el.kind === "u8" ? el.val & 255 : 0;
                    }
                    await writer.write({ kind: "binary", data: bytes });
                  }
                }
                if (items.length === 0) {
                  if (isClosed(readerHandle)) break;
                  await new Promise((r) => queueMicrotask(() => r(void 0)));
                }
              }
              await writer.close().catch(() => void 0);
            } finally {
              writer.releaseLock();
            }
          })();
          pumps.push(pump);
        }
        return encodeFrame([{ kind: "stream", handle: writerHandle }]);
      }
      case "[resource-drop]connection": {
        const values = decodeFrame(args);
        const first = values[0];
        if (first && first.kind === "own") {
          const state = conns.get(first.handle);
          if (state?.connection) state.connection.close();
          conns.delete(first.handle);
        }
        void encodeConnectError;
        return emptyFrame();
      }
    }
  });
  router.awaitAll = async () => {
    await Promise.all([...conns.values()].map((s) => s.promise.catch(() => void 0)));
    await Promise.all(pumps.map((p) => p.catch(() => void 0)));
  };
  router.liveHandles = () => conns.size;
  router.outboundReaderHandle = (h) => conns.get(h)?.outboundReaderHandle;
  return router;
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
  StreamPump,
  StreamSink,
  StubKvNamespace,
  SubstrateProtocol,
  TAG_BOOL,
  TAG_BORROW,
  TAG_ENUM,
  TAG_LIST,
  TAG_OPTION,
  TAG_OWN,
  TAG_RECORD,
  TAG_RESULT,
  TAG_S16,
  TAG_S32,
  TAG_S64,
  TAG_S8,
  TAG_STREAM,
  TAG_STRING,
  TAG_TUPLE,
  TAG_U16,
  TAG_U32,
  TAG_U64,
  TAG_U8,
  TAG_VARIANT,
  WireConnection,
  WireInFlight,
  asyncIterableToReadableStream,
  buildDefaultPolyfill,
  buildFreshWasi,
  buildImportsFromCaps,
  camelCaseMembers,
  configureHostJs,
  decodeFrame,
  emptyFrame,
  encodeFrame,
  encodeValue,
  fetchAsyncSend,
  getContinuityKvProtocol,
  getContinuitySubstrateProtocol,
  getHostKvProtocol,
  hasBrowserWebsocket,
  hasDuplexFetch,
  isAcceptedCap,
  makeContinuityKvImports2 as makeContinuityKvImports,
  makeContinuityKvImports as makeContinuityKvImportsBound,
  makeContinuitySubstrateImports,
  makeFetchAsyncTaggedWireRouter,
  makeFetchAsyncWireImpl,
  makeHostJsImports,
  makeHostKvImports,
  makeHttpImports,
  makeKvImports,
  makeSubstrateImports,
  makeTimersImports,
  makeWebsocketAsyncTaggedWireRouter,
  makeWebsocketAsyncWireImpl,
  makeWebsocketImports,
  makeWorkersStubImports,
  readValue,
  readableStreamToAsyncIterable,
  setContinuityKvProtocol,
  setContinuitySubstrateProtocol,
  setHostKvProtocol,
  setHttpFetchImpl,
  setWebsocketConnectionCls,
  unwrapArgs,
  websocketConnect,
  wrapResults
};
//# sourceMappingURL=index.js.map