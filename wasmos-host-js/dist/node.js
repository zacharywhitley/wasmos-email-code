import {
  CTRL_BODY_LEN,
  CTRL_ERR_CODE,
  CTRL_ERR_MSG_LEN,
  CTRL_HEADERS_LEN,
  CTRL_NUM_HEADERS,
  CTRL_RESERVED,
  CTRL_SIGNAL,
  CTRL_SLOTS,
  CTRL_STATUS,
  DATA_OFFSET,
  DEFAULT_BUFFER_BYTES,
  ERR_INVALID_ARG,
  ERR_NETWORK,
  ERR_OK,
  ERR_OTHER,
  ERR_TIMEOUT,
  ERR_TOO_LARGE,
  ERR_UNSUPPORTED,
  MIN_BUFFER_BYTES,
  SIGNAL_PENDING,
  SIGNAL_READY,
  WS_CTRL_ERR_CODE,
  WS_CTRL_ERR_MSG_LEN,
  WS_CTRL_RESERVED_A,
  WS_CTRL_RESERVED_B,
  WS_CTRL_RESERVED_C,
  WS_CTRL_RES_1,
  WS_CTRL_RES_2,
  WS_CTRL_SIGNAL,
  WS_CTRL_SLOTS,
  WS_DATA_OFFSET,
  WS_DEFAULT_BUFFER_BYTES,
  WS_ERR_CLOSED,
  WS_ERR_INVALID_ARG,
  WS_ERR_NETWORK,
  WS_ERR_OK,
  WS_ERR_OTHER,
  WS_ERR_TIMEOUT,
  WS_ERR_TOO_LARGE,
  WS_ERR_UNSUPPORTED,
  WS_FRAME_BINARY,
  WS_FRAME_TEXT,
  WS_MIN_BUFFER_BYTES,
  WS_SIGNAL_PENDING,
  WS_SIGNAL_READY,
  decodeOpenResponse,
  decodeRecvResponse,
  decodeResponse,
  decodeVoidResponse,
  encodeOpenSuccess,
  encodeRecvSuccess,
  encodeResponseSuccess,
  encodeVoidSuccess,
  isHttpFetchRequestMessage,
  isWsRequestMessage,
  writeErrorInto,
  writeWsErrorInto
} from "./chunk-LAT5ZY6A.js";
import {
  makeContinuityKvImports as makeContinuityKvImports2,
  setHttpFetchImpl,
  setWebsocketConnectionCls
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

// src/http-node.ts
import { parentPort, isMainThread } from "worker_threads";
function enableHttpForNodeWorker(options = {}) {
  if (isMainThread || parentPort == null) {
    throw new Error(
      "wasmos:host/http: enableHttpForNodeWorker must be called from a Node worker thread; the main thread has no parentPort to proxy fetch through."
    );
  }
  const port = parentPort;
  const bufferBytes = Math.max(
    MIN_BUFFER_BYTES,
    options.bufferBytes ?? DEFAULT_BUFFER_BYTES
  );
  const waitSlackMs = Math.max(0, options.waitSlackMs ?? 5e3);
  const client = makeHttpNodeWorkerClient(port, bufferBytes, waitSlackMs);
  setHttpFetchImpl(client);
}
function makeHttpNodeWorkerClient(port, bufferBytes, waitSlackMs) {
  return (req) => {
    const sab = new SharedArrayBuffer(bufferBytes);
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS);
    Atomics.store(ctrl, CTRL_SIGNAL, SIGNAL_PENDING);
    port.postMessage({
      __wasmosHttp: "fetch",
      sab,
      req
    });
    const waitMs = computeWaitMs(req.timeoutNs, waitSlackMs);
    const outcome = waitMs === Infinity ? Atomics.wait(ctrl, CTRL_SIGNAL, SIGNAL_PENDING) : Atomics.wait(ctrl, CTRL_SIGNAL, SIGNAL_PENDING, waitMs);
    if (outcome === "timed-out") {
      throw new Error(
        `wasmos:host/http: timed out waiting ${waitMs}ms for parent-side fetch to respond (url=${req.url}). Confirm runHttpNodeMainHandler(worker) was installed on the parent.`
      );
    }
    return decodeResponse(sab);
  };
}
function computeWaitMs(timeoutNs, slackMs) {
  if (timeoutNs <= 0n) return Infinity;
  const ms = Number((timeoutNs + 999999n) / 1000000n);
  return Math.min(ms + slackMs, Number.MAX_SAFE_INTEGER);
}
function runHttpNodeMainHandler(worker, options = {}) {
  const doFetch = options.fetch ?? globalThis.fetch;
  if (typeof doFetch !== "function") {
    throw new Error(
      "wasmos:host/http: runHttpNodeMainHandler needs a fetch() impl. Node 18+ ships one on globalThis, or pass options.fetch explicitly."
    );
  }
  const reject = options.rejectRequest;
  const handler = (msg) => {
    if (!isHttpFetchRequestMessage(msg)) return;
    void serviceOneRequest(msg.sab, msg.req, doFetch, reject);
  };
  worker.on("message", handler);
  return () => {
    worker.off("message", handler);
  };
}
async function serviceOneRequest(sab, req, doFetch, reject) {
  try {
    if (reject) {
      const why = reject(req);
      if (why !== null && why !== void 0) {
        writeErrorInto(sab, ERR_INVALID_ARG, `wasmos:host/http: invalid-argument: ${why}`);
        wake(sab);
        return;
      }
    }
    const headers = new Headers();
    for (const [name, value] of req.headers) {
      try {
        headers.append(name, new TextDecoder().decode(value));
      } catch (e) {
        writeErrorInto(
          sab,
          ERR_INVALID_ARG,
          `wasmos:host/http: invalid-argument: header ${JSON.stringify(name)} rejected: ${errText(e)}`
        );
        wake(sab);
        return;
      }
    }
    const controller = new AbortController();
    let timeoutHandle;
    if (req.timeoutNs > 0n) {
      const ms = Number((req.timeoutNs + 999999n) / 1000000n);
      timeoutHandle = setTimeout(() => controller.abort(new TimeoutSentinel()), ms);
    }
    let res;
    try {
      const methodUpper = req.method.toUpperCase();
      const hasBody = req.body.length > 0 && methodUpper !== "GET" && methodUpper !== "HEAD";
      res = await doFetch(req.url, {
        method: req.method,
        headers,
        // Uint8Array is a valid BodyInit in Node's undici and every
        // browser, but the DOM lib types don't include it in the
        // union — cast rather than convert to Blob so we don't mint
        // a spurious `content-type: application/octet-stream`.
        body: hasBody ? req.body : void 0,
        signal: controller.signal
      });
    } catch (e) {
      if (isTimeoutAbort(e)) {
        const ms = Number((req.timeoutNs + 999999n) / 1000000n);
        writeErrorInto(
          sab,
          ERR_TIMEOUT,
          `wasmos:host/http: request timed out after ${ms}ms (url=${req.url})`
        );
      } else if (isInvalidUrlOrArg(e)) {
        writeErrorInto(
          sab,
          ERR_INVALID_ARG,
          `wasmos:host/http: invalid-argument: ${errText(e)}`
        );
      } else {
        writeErrorInto(
          sab,
          ERR_NETWORK,
          `wasmos:host/http: network error: ${errText(e)}`
        );
      }
      wake(sab);
      return;
    } finally {
      if (timeoutHandle !== void 0) clearTimeout(timeoutHandle);
    }
    let bodyBuf;
    try {
      bodyBuf = await res.arrayBuffer();
    } catch (e) {
      writeErrorInto(
        sab,
        ERR_NETWORK,
        `wasmos:host/http: network error reading body: ${errText(e)}`
      );
      wake(sab);
      return;
    }
    const respHeaders = [];
    res.headers.forEach((value, name) => {
      respHeaders.push([name, new TextEncoder().encode(value)]);
    });
    const ok = encodeResponseSuccess(sab, res.status, respHeaders, new Uint8Array(bodyBuf));
    void ok;
    wake(sab);
  } catch (e) {
    writeErrorInto(sab, ERR_OTHER, `wasmos:host/http: ${errText(e)}`);
    wake(sab);
  }
}
var TimeoutSentinel = class extends Error {
  constructor() {
    super("wasmos:host/http: internal timeout sentinel");
    this.name = "TimeoutSentinel";
  }
};
function isTimeoutAbort(e) {
  if (e instanceof TimeoutSentinel) return true;
  if (typeof e === "object" && e !== null) {
    const cause = e.cause;
    if (cause instanceof TimeoutSentinel) return true;
    const name = e.name;
    if (name === "AbortError" || name === "TimeoutError") return true;
  }
  return false;
}
function isInvalidUrlOrArg(e) {
  if (e instanceof TypeError) {
    const msg = (e.message ?? "").toLowerCase();
    if (msg.includes("url") || msg.includes("parse") || msg.includes("invalid")) return true;
  }
  return false;
}
function errText(e) {
  if (e instanceof Error) return e.message;
  return String(e);
}
function wake(sab) {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS);
  Atomics.store(ctrl, CTRL_SIGNAL, SIGNAL_READY);
  Atomics.notify(ctrl, CTRL_SIGNAL, 1);
  void DATA_OFFSET;
}

// src/websocket-node.ts
import { parentPort as parentPort2, isMainThread as isMainThread2 } from "worker_threads";
function enableWebsocketForNodeWorker(options = {}) {
  if (isMainThread2 || parentPort2 == null) {
    throw new Error(
      "wasmos:host/websocket: enableWebsocketForNodeWorker must be called from a Node worker thread; the main thread has no parentPort to proxy WebSocket calls through."
    );
  }
  const port = parentPort2;
  const bufferBytes = Math.max(
    WS_MIN_BUFFER_BYTES,
    options.bufferBytes ?? WS_DEFAULT_BUFFER_BYTES
  );
  const openTimeoutMs = options.openTimeoutMs ?? 3e4;
  const cls = makeWebsocketNodeConnectionCls(port, bufferBytes, openTimeoutMs);
  setWebsocketConnectionCls(cls);
}
function makeWebsocketNodeConnectionCls(port, bufferBytes, openTimeoutMs) {
  const roundtrip = (msg, waitMs) => {
    const sab = new SharedArrayBuffer(bufferBytes);
    const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS);
    Atomics.store(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_PENDING);
    port.postMessage({ ...msg, sab });
    const outcome = waitMs === Infinity ? Atomics.wait(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_PENDING) : Atomics.wait(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_PENDING, waitMs);
    if (outcome === "timed-out") {
      throw new Error(
        `wasmos:host/websocket: timed out waiting ${waitMs}ms for parent-side reply. Confirm runWebsocketNodeMainHandler(worker) was installed on the parent.`
      );
    }
    return sab;
  };
  class WsConnectionNode {
    constructor(connId) {
      this.connId = connId;
    }
    connId;
    static open(url, subprotocols, headers) {
      const sab = roundtrip(
        { __wasmosWs: "open", url, subprotocols, headers },
        openTimeoutMs
      );
      const connId = decodeOpenResponse(sab);
      return new WsConnectionNode(connId);
    }
    send(frame) {
      const sab = roundtrip(
        { __wasmosWs: "send", connId: this.connId, frame },
        Infinity
      );
      decodeVoidResponse(sab);
    }
    recv() {
      const sab = roundtrip(
        { __wasmosWs: "recv", connId: this.connId },
        Infinity
      );
      return decodeRecvResponse(sab);
    }
    close(code, reason) {
      const sab = roundtrip(
        { __wasmosWs: "close", connId: this.connId, code, reason },
        openTimeoutMs
      );
      decodeVoidResponse(sab);
    }
  }
  return WsConnectionNode;
}
function runWebsocketNodeMainHandler(worker, options = {}) {
  const Ctor = options.WebSocket ?? globalThis.WebSocket;
  if (typeof Ctor !== "function") {
    throw new Error(
      "wasmos:host/websocket: runWebsocketNodeMainHandler needs a WebSocket constructor. Node 22+ ships one on globalThis; on older Node pass options.WebSocket (e.g. from the `ws` npm package)."
    );
  }
  const rejectOpen = options.rejectOpen;
  const conns = /* @__PURE__ */ new Map();
  let nextId = 1;
  const handler = (msg) => {
    if (!isWsRequestMessage(msg)) return;
    switch (msg.__wasmosWs) {
      case "open":
        void serviceOpen(
          msg.sab,
          msg.url,
          msg.subprotocols,
          msg.headers,
          Ctor,
          rejectOpen,
          conns,
          () => nextId++
        );
        return;
      case "send":
        void serviceSend(msg.sab, msg.connId, msg.frame, conns);
        return;
      case "recv":
        serviceRecv(msg.sab, msg.connId, conns);
        return;
      case "close":
        serviceClose(msg.sab, msg.connId, msg.code, msg.reason, conns);
        return;
    }
  };
  worker.on("message", handler);
  return () => {
    worker.off("message", handler);
    for (const st of conns.values()) {
      try {
        st.ws.close(1001, "handler teardown");
      } catch {
      }
    }
    conns.clear();
  };
}
async function serviceOpen(sab, url, subprotocols, headers, Ctor, rejectOpen, conns, allocId) {
  try {
    if (rejectOpen) {
      const why = rejectOpen(url);
      if (why !== null && why !== void 0) {
        writeWsErrorInto(
          sab,
          WS_ERR_INVALID_ARG,
          `wasmos:host/websocket: invalid-argument: ${why}`
        );
        wake2(sab);
        return;
      }
    }
    let parsed;
    try {
      parsed = new URL(url);
    } catch (e) {
      writeWsErrorInto(
        sab,
        WS_ERR_INVALID_ARG,
        `wasmos:host/websocket: invalid-argument: ${errText2(e)}`
      );
      wake2(sab);
      return;
    }
    if (parsed.protocol !== "ws:" && parsed.protocol !== "wss:") {
      writeWsErrorInto(
        sab,
        WS_ERR_INVALID_ARG,
        `wasmos:host/websocket: invalid-argument: url must be ws: or wss:, got ${parsed.protocol}`
      );
      wake2(sab);
      return;
    }
    let ctorOpts;
    if (headers && headers.length > 0) {
      const hMap = {};
      const dec = new TextDecoder();
      for (const [name, value] of headers) {
        hMap[name] = dec.decode(value);
      }
      ctorOpts = { headers: hMap };
    }
    let ws;
    try {
      ws = new Ctor(
        url,
        subprotocols && subprotocols.length > 0 ? [...subprotocols] : void 0,
        ctorOpts
      );
    } catch (e) {
      writeWsErrorInto(
        sab,
        WS_ERR_INVALID_ARG,
        `wasmos:host/websocket: invalid-argument: ${errText2(e)}`
      );
      wake2(sab);
      return;
    }
    try {
      ws.binaryType = "arraybuffer";
    } catch {
    }
    const opened = new Promise((res) => {
      const onOpen = () => {
        ws.removeEventListener("open", onOpen);
        ws.removeEventListener("error", onError);
        res(null);
      };
      const onError = (ev) => {
        ws.removeEventListener("open", onOpen);
        ws.removeEventListener("error", onError);
        res(new Error(extractErrorText(ev, "connect")));
      };
      ws.addEventListener("open", onOpen);
      ws.addEventListener("error", onError);
    });
    const err = await opened;
    if (err) {
      writeWsErrorInto(
        sab,
        WS_ERR_NETWORK,
        `wasmos:host/websocket: network error: ${err.message}`
      );
      wake2(sab);
      return;
    }
    const id = allocId();
    const state = {
      id,
      ws,
      frameQueue: [],
      pendingRecv: null,
      terminalError: null
    };
    conns.set(id, state);
    ws.addEventListener("message", (ev) => {
      const frame = messageEventToFrame(ev);
      if (state.pendingRecv) {
        const target = state.pendingRecv;
        state.pendingRecv = null;
        encodeRecvSuccess(target, frame);
        wake2(target);
      } else {
        state.frameQueue.push(frame);
      }
    });
    const terminate = (code, msg) => {
      if (state.terminalError) return;
      state.terminalError = { code, message: msg };
      if (state.pendingRecv) {
        const target = state.pendingRecv;
        state.pendingRecv = null;
        writeWsErrorInto(target, code, msg);
        wake2(target);
      }
    };
    ws.addEventListener("close", (ev) => {
      const { code: closeCode, reason } = extractCloseInfo(ev);
      const isClean = closeCode === 1e3 || closeCode === 1005 || closeCode === 0;
      terminate(
        isClean ? WS_ERR_CLOSED : WS_ERR_NETWORK,
        `wasmos:host/websocket: connection closed (code=${closeCode}${reason ? `, reason=${JSON.stringify(reason)}` : ""})`
      );
    });
    ws.addEventListener("error", (ev) => {
      terminate(
        WS_ERR_NETWORK,
        `wasmos:host/websocket: network error: ${extractErrorText(ev, "transport")}`
      );
    });
    encodeOpenSuccess(sab, id);
    wake2(sab);
  } catch (e) {
    writeWsErrorInto(sab, WS_ERR_OTHER, `wasmos:host/websocket: ${errText2(e)}`);
    wake2(sab);
  }
}
async function serviceSend(sab, connId, frame, conns) {
  try {
    const st = conns.get(connId);
    if (!st) {
      writeWsErrorInto(
        sab,
        WS_ERR_INVALID_ARG,
        `wasmos:host/websocket: invalid-argument: no connection with id ${connId}`
      );
      wake2(sab);
      return;
    }
    if (st.terminalError) {
      writeWsErrorInto(sab, st.terminalError.code, st.terminalError.message);
      wake2(sab);
      return;
    }
    try {
      if (frame.tag === "text") {
        st.ws.send(frame.val);
      } else {
        st.ws.send(frame.val);
      }
      encodeVoidSuccess(sab);
    } catch (e) {
      writeWsErrorInto(
        sab,
        WS_ERR_NETWORK,
        `wasmos:host/websocket: network error on send: ${errText2(e)}`
      );
    }
    wake2(sab);
  } catch (e) {
    writeWsErrorInto(sab, WS_ERR_OTHER, `wasmos:host/websocket: ${errText2(e)}`);
    wake2(sab);
  }
}
function serviceRecv(sab, connId, conns) {
  const st = conns.get(connId);
  if (!st) {
    writeWsErrorInto(
      sab,
      WS_ERR_INVALID_ARG,
      `wasmos:host/websocket: invalid-argument: no connection with id ${connId}`
    );
    wake2(sab);
    return;
  }
  if (st.frameQueue.length > 0) {
    const frame = st.frameQueue.shift();
    encodeRecvSuccess(sab, frame);
    wake2(sab);
    return;
  }
  if (st.terminalError) {
    writeWsErrorInto(sab, st.terminalError.code, st.terminalError.message);
    wake2(sab);
    return;
  }
  if (st.pendingRecv) {
    writeWsErrorInto(
      sab,
      WS_ERR_OTHER,
      `wasmos:host/websocket: concurrent recv on connection ${connId} (should be impossible)`
    );
    wake2(sab);
    return;
  }
  st.pendingRecv = sab;
}
function serviceClose(sab, connId, code, reason, conns) {
  try {
    const st = conns.get(connId);
    if (!st) {
      writeWsErrorInto(
        sab,
        WS_ERR_INVALID_ARG,
        `wasmos:host/websocket: invalid-argument: no connection with id ${connId}`
      );
      wake2(sab);
      return;
    }
    try {
      st.ws.close(code, reason);
      encodeVoidSuccess(sab);
    } catch (e) {
      writeWsErrorInto(
        sab,
        WS_ERR_NETWORK,
        `wasmos:host/websocket: network error on close: ${errText2(e)}`
      );
    }
    wake2(sab);
  } catch (e) {
    writeWsErrorInto(sab, WS_ERR_OTHER, `wasmos:host/websocket: ${errText2(e)}`);
    wake2(sab);
    void WS_ERR_TIMEOUT;
  }
}
function messageEventToFrame(ev) {
  const data = typeof ev === "object" && ev !== null && "data" in ev ? ev.data : ev;
  if (typeof data === "string") {
    return { tag: "text", val: data };
  }
  if (data instanceof Uint8Array) {
    const copy = new Uint8Array(data.length);
    copy.set(data);
    return { tag: "binary", val: copy };
  }
  if (data instanceof ArrayBuffer) {
    return { tag: "binary", val: new Uint8Array(data) };
  }
  return {
    tag: "binary",
    val: new TextEncoder().encode(
      `wasmos:host/websocket: unsupported message data shape (${typeof data})`
    )
  };
}
function extractCloseInfo(ev) {
  if (typeof ev === "object" && ev !== null) {
    const code = ev.code;
    const reason = ev.reason;
    return {
      code: typeof code === "number" ? code : 1006,
      reason: typeof reason === "string" ? reason : ""
    };
  }
  return { code: 1006, reason: "" };
}
function extractErrorText(ev, fallback) {
  if (ev instanceof Error) return ev.message;
  if (typeof ev === "object" && ev !== null) {
    const e = ev;
    if (e.error instanceof Error) return e.error.message;
    if (typeof e.message === "string") return e.message;
  }
  return fallback;
}
function errText2(e) {
  if (e instanceof Error) return e.message;
  return String(e);
}
function wake2(sab) {
  const ctrl = new Int32Array(sab, 0, WS_CTRL_SLOTS);
  Atomics.store(ctrl, WS_CTRL_SIGNAL, WS_SIGNAL_READY);
  Atomics.notify(ctrl, WS_CTRL_SIGNAL, 1);
}

// src/kv-node.ts
function makeInMemoryKvForNode() {
  const protocol = new KvProtocol();
  return { protocol, imports: makeKvImports(protocol) };
}

// src/continuity-node.ts
function makeContinuityBundleForNode(options) {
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
  CTRL_BODY_LEN,
  CTRL_ERR_CODE,
  CTRL_ERR_MSG_LEN,
  CTRL_HEADERS_LEN,
  CTRL_NUM_HEADERS,
  CTRL_RESERVED,
  CTRL_SIGNAL,
  CTRL_SLOTS,
  CTRL_STATUS,
  ContinuityKvProtocol,
  DATA_OFFSET,
  DEFAULT_BUFFER_BYTES,
  ERR_INVALID_ARG,
  ERR_NETWORK,
  ERR_OK,
  ERR_OTHER,
  ERR_TIMEOUT,
  ERR_TOO_LARGE,
  ERR_UNSUPPORTED,
  FenceError,
  FenceGuard,
  KvProtocol,
  MIN_BUFFER_BYTES,
  SIGNAL_PENDING,
  SIGNAL_READY,
  SubstrateProtocol,
  WS_CTRL_ERR_CODE,
  WS_CTRL_ERR_MSG_LEN,
  WS_CTRL_RESERVED_A,
  WS_CTRL_RESERVED_B,
  WS_CTRL_RESERVED_C,
  WS_CTRL_RES_1,
  WS_CTRL_RES_2,
  WS_CTRL_SIGNAL,
  WS_CTRL_SLOTS,
  WS_DATA_OFFSET,
  WS_DEFAULT_BUFFER_BYTES,
  WS_ERR_CLOSED,
  WS_ERR_INVALID_ARG,
  WS_ERR_NETWORK,
  WS_ERR_OK,
  WS_ERR_OTHER,
  WS_ERR_TIMEOUT,
  WS_ERR_TOO_LARGE,
  WS_ERR_UNSUPPORTED,
  WS_FRAME_BINARY,
  WS_FRAME_TEXT,
  WS_MIN_BUFFER_BYTES,
  WS_SIGNAL_PENDING,
  WS_SIGNAL_READY,
  decodeOpenResponse,
  decodeRecvResponse,
  decodeResponse,
  decodeVoidResponse,
  enableHttpForNodeWorker,
  enableWebsocketForNodeWorker,
  encodeOpenSuccess,
  encodeRecvSuccess,
  encodeResponseSuccess,
  encodeVoidSuccess,
  isHttpFetchRequestMessage,
  isWsRequestMessage,
  makeContinuityBundleForNode,
  makeContinuityKvImports2 as makeContinuityKvImports,
  makeInMemoryKvForNode,
  makeKvImports,
  makeSubstrateImports,
  runHttpNodeMainHandler,
  runWebsocketNodeMainHandler,
  writeErrorInto,
  writeWsErrorInto
};
//# sourceMappingURL=node.js.map