import {
  setHttpFetchImpl
} from "./chunk-F4H5R5LJ.js";

// src/http-node.ts
import { parentPort, isMainThread } from "worker_threads";

// src/http-protocol.ts
var CTRL_SIGNAL = 0;
var CTRL_STATUS = 1;
var CTRL_ERR_CODE = 2;
var CTRL_NUM_HEADERS = 3;
var CTRL_HEADERS_LEN = 4;
var CTRL_BODY_LEN = 5;
var CTRL_ERR_MSG_LEN = 6;
var CTRL_RESERVED = 7;
var CTRL_SLOTS = 8;
var DATA_OFFSET = CTRL_SLOTS * 4;
var SIGNAL_PENDING = 0;
var SIGNAL_READY = 1;
var ERR_OK = 0;
var ERR_TIMEOUT = 1;
var ERR_NETWORK = 2;
var ERR_INVALID_ARG = 3;
var ERR_TOO_LARGE = 4;
var ERR_UNSUPPORTED = 5;
var ERR_OTHER = 99;
var DEFAULT_BUFFER_BYTES = 4 * 1024 * 1024;
var MIN_BUFFER_BYTES = DATA_OFFSET + 64;
function isHttpFetchRequestMessage(msg) {
  return typeof msg === "object" && msg !== null && msg.__wasmosHttp === "fetch";
}
var _enc = new TextEncoder();
var _dec = new TextDecoder();
function encodeResponseSuccess(sab, status, headers, body) {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS);
  let headersLen = 0;
  const encodedNames = new Array(headers.length);
  for (let i = 0; i < headers.length; i++) {
    const [name, value] = headers[i];
    const encName = _enc.encode(name);
    encodedNames[i] = encName;
    headersLen += 4 + encName.length + 4 + value.length;
  }
  const totalDataLen = headersLen + body.length;
  if (DATA_OFFSET + totalDataLen > sab.byteLength) {
    writeErrorInto(
      sab,
      ERR_TOO_LARGE,
      `wasmos:host/http: response too large (${totalDataLen} bytes payload) for shared buffer (${sab.byteLength} bytes total). Increase the client's bufferBytes option or shrink the response.`
    );
    return false;
  }
  const data = new Uint8Array(sab, DATA_OFFSET, totalDataLen);
  const view = new DataView(sab, DATA_OFFSET, totalDataLen);
  let off = 0;
  for (let i = 0; i < headers.length; i++) {
    const [, value] = headers[i];
    const name = encodedNames[i];
    view.setUint32(off, name.length, true);
    off += 4;
    data.set(name, off);
    off += name.length;
    view.setUint32(off, value.length, true);
    off += 4;
    data.set(value, off);
    off += value.length;
  }
  data.set(body, off);
  ctrl[CTRL_STATUS] = status & 65535;
  ctrl[CTRL_ERR_CODE] = ERR_OK;
  ctrl[CTRL_NUM_HEADERS] = headers.length;
  ctrl[CTRL_HEADERS_LEN] = headersLen;
  ctrl[CTRL_BODY_LEN] = body.length;
  ctrl[CTRL_ERR_MSG_LEN] = 0;
  return true;
}
function writeErrorInto(sab, errCode, message) {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS);
  const encoded = _enc.encode(message);
  const maxLen = sab.byteLength - DATA_OFFSET;
  const finalLen = Math.min(encoded.length, maxLen);
  new Uint8Array(sab, DATA_OFFSET, finalLen).set(encoded.subarray(0, finalLen));
  ctrl[CTRL_STATUS] = 0;
  ctrl[CTRL_ERR_CODE] = errCode;
  ctrl[CTRL_NUM_HEADERS] = 0;
  ctrl[CTRL_HEADERS_LEN] = 0;
  ctrl[CTRL_BODY_LEN] = 0;
  ctrl[CTRL_ERR_MSG_LEN] = finalLen;
}
function decodeResponse(sab) {
  const ctrl = new Int32Array(sab, 0, CTRL_SLOTS);
  const errCode = ctrl[CTRL_ERR_CODE];
  if (errCode !== ERR_OK) {
    const msgLen = ctrl[CTRL_ERR_MSG_LEN];
    const msg = msgLen > 0 ? _dec.decode(new Uint8Array(sab, DATA_OFFSET, msgLen)) : `wasmos:host/http: error code ${errCode}`;
    throw new Error(msg);
  }
  const status = ctrl[CTRL_STATUS] & 65535;
  const numHeaders = ctrl[CTRL_NUM_HEADERS];
  const headersLen = ctrl[CTRL_HEADERS_LEN];
  const bodyLen = ctrl[CTRL_BODY_LEN];
  const data = new Uint8Array(sab, DATA_OFFSET, headersLen + bodyLen);
  const view = new DataView(sab, DATA_OFFSET, headersLen + bodyLen);
  const headers = new Array(numHeaders);
  let off = 0;
  for (let i = 0; i < numHeaders; i++) {
    const nameLen = view.getUint32(off, true);
    off += 4;
    const name = _dec.decode(data.subarray(off, off + nameLen));
    off += nameLen;
    const valueLen = view.getUint32(off, true);
    off += 4;
    const value = new Uint8Array(valueLen);
    value.set(data.subarray(off, off + valueLen));
    off += valueLen;
    headers[i] = [name, value];
  }
  const body = new Uint8Array(bodyLen);
  body.set(data.subarray(headersLen, headersLen + bodyLen));
  return { status, headers, body };
}

// src/http-node.ts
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
  decodeResponse,
  enableHttpForNodeWorker,
  encodeResponseSuccess,
  isHttpFetchRequestMessage,
  runHttpNodeMainHandler,
  writeErrorInto
};
//# sourceMappingURL=node.js.map