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
  decodeResponse,
  encodeResponseSuccess,
  isHttpFetchRequestMessage,
  writeErrorInto
} from "./chunk-O4MOUNIT.js";
import {
  setHttpFetchImpl
} from "./chunk-R3WOJU56.js";

// src/http-browser.ts
function enableHttpForBrowserWorker(options) {
  if (typeof SharedArrayBuffer !== "function") {
    throw new Error(
      "wasmos:host/http: SharedArrayBuffer is unavailable \u2014 the hosting page must be cross-origin isolated (Cross-Origin-Opener-Policy: same-origin, Cross-Origin-Embedder-Policy: require-corp) for the SAB HTTP transport to work."
    );
  }
  if (typeof Atomics === "undefined" || typeof Atomics.wait !== "function") {
    throw new Error(
      "wasmos:host/http: Atomics.wait is unavailable in this environment; the SAB HTTP transport cannot bridge sync wasm to async fetch here."
    );
  }
  const target = options.port;
  if (target == null || typeof target.postMessage !== "function") {
    throw new Error(
      `wasmos:host/http: enableHttpForBrowserWorker requires a MessagePort or Worker as \`port\` \u2014 got ${target === null ? "null" : typeof target}.`
    );
  }
  if (typeof target.start === "function") {
    try {
      target.start();
    } catch {
    }
  }
  const bufferBytes = Math.max(
    MIN_BUFFER_BYTES,
    options.bufferBytes ?? DEFAULT_BUFFER_BYTES
  );
  const waitSlackMs = Math.max(0, options.waitSlackMs ?? 5e3);
  setHttpFetchImpl(makeHttpBrowserWorkerClient(target, bufferBytes, waitSlackMs));
}
function makeHttpBrowserWorkerClient(target, bufferBytes, waitSlackMs) {
  return (req) => {
    const sab = new SharedArrayBuffer(bufferBytes);
    const ctrl = new Int32Array(sab, 0, CTRL_SLOTS);
    Atomics.store(ctrl, CTRL_SIGNAL, SIGNAL_PENDING);
    target.postMessage({
      __wasmosHttp: "fetch",
      sab,
      req
    });
    const waitMs = computeWaitMs(req.timeoutNs, waitSlackMs);
    const outcome = waitMs === Infinity ? Atomics.wait(ctrl, CTRL_SIGNAL, SIGNAL_PENDING) : Atomics.wait(ctrl, CTRL_SIGNAL, SIGNAL_PENDING, waitMs);
    if (outcome === "timed-out") {
      throw new Error(
        `wasmos:host/http: timed out waiting ${waitMs}ms for fetch worker to respond (url=${req.url}). Confirm runHttpBrowserFetchWorker was installed on the other end of the port.`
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
function runHttpBrowserFetchWorker(options = {}) {
  const doFetch = options.fetch ?? globalThis.fetch;
  if (typeof doFetch !== "function") {
    throw new Error(
      "wasmos:host/http: runHttpBrowserFetchWorker needs a fetch() impl. Browsers ship one on globalThis; pass options.fetch to inject a mock."
    );
  }
  const source = options.port ?? globalThis;
  if (typeof source.addEventListener !== "function") {
    throw new Error(
      "wasmos:host/http: runHttpBrowserFetchWorker: source has no addEventListener \u2014 must run inside a Worker (so `self` is a DedicatedWorkerGlobalScope) or be given a MessagePort via options.port."
    );
  }
  if (typeof source.start === "function") {
    try {
      source.start();
    } catch {
    }
  }
  const reject = options.rejectRequest;
  const handler = (ev) => {
    const msg = ev.data;
    if (!isHttpFetchRequestMessage(msg)) return;
    void serviceOneRequest(msg.sab, msg.req, doFetch, reject);
  };
  source.addEventListener("message", handler);
  return () => {
    source.removeEventListener("message", handler);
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
        // Uint8Array is a valid BodyInit in every browser fetch, but
        // the DOM lib types don't include it in the union — cast
        // rather than convert to Blob so we don't mint a spurious
        // `content-type: application/octet-stream`.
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
  enableHttpForBrowserWorker,
  encodeResponseSuccess,
  isHttpFetchRequestMessage,
  runHttpBrowserFetchWorker,
  writeErrorInto
};
//# sourceMappingURL=browser.js.map