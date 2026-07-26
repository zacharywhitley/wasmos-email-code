import {
  enableWebsocketForJspi,
  makeJspiWebsocketClose,
  makeJspiWebsocketOpen,
  makeJspiWebsocketRecv,
  makeJspiWebsocketSend
} from "./chunk-BTYD6GU4.js";
import {
  makeHostJsImports
} from "./chunk-BJCXT222.js";

// src/http-jspi.ts
function makeJspiHttpFetch(options = {}) {
  const doFetch = options.fetch ?? globalThis.fetch;
  if (typeof doFetch !== "function") {
    throw new Error(
      "wasmos:host/http: makeJspiHttpFetch needs a fetch() impl. Modern browsers, Node 18+, workerd, Deno, and Bun all ship one on globalThis; pass options.fetch to inject a mock."
    );
  }
  const reject = options.rejectRequest;
  return async (req) => {
    if (reject) {
      const why = reject(req);
      if (why !== null && why !== void 0) {
        throw new Error(`wasmos:host/http: invalid-argument: ${why}`);
      }
    }
    const headers = new Headers();
    for (const [name, value] of req.headers) {
      try {
        headers.append(name, new TextDecoder().decode(value));
      } catch (e) {
        throw new Error(
          `wasmos:host/http: invalid-argument: header ${JSON.stringify(name)} rejected: ${errText(e)}`
        );
      }
    }
    const controller = new AbortController();
    let timeoutHandle;
    if (req.timeoutNs > 0n) {
      const ms = Number((req.timeoutNs + 999999n) / 1000000n);
      timeoutHandle = setTimeout(
        () => controller.abort(new TimeoutSentinel()),
        ms
      );
    }
    let res;
    try {
      const methodUpper = req.method.toUpperCase();
      const hasBody = req.body.length > 0 && methodUpper !== "GET" && methodUpper !== "HEAD";
      res = await doFetch(req.url, {
        method: req.method,
        headers,
        // Uint8Array is a valid BodyInit in every browser/Node/workerd
        // fetch, but the DOM lib types don't include it in the union —
        // cast rather than convert to Blob so we don't mint a spurious
        // `content-type: application/octet-stream`.
        body: hasBody ? req.body : void 0,
        signal: controller.signal
      });
    } catch (e) {
      if (isTimeoutAbort(e)) {
        const ms = Number((req.timeoutNs + 999999n) / 1000000n);
        throw new Error(
          `wasmos:host/http: request timed out after ${ms}ms (url=${req.url})`
        );
      }
      if (isInvalidUrlOrArg(e)) {
        throw new Error(
          `wasmos:host/http: invalid-argument: ${errText(e)}`
        );
      }
      throw new Error(`wasmos:host/http: network error: ${errText(e)}`);
    } finally {
      if (timeoutHandle !== void 0) clearTimeout(timeoutHandle);
    }
    let bodyBuf;
    try {
      bodyBuf = await res.arrayBuffer();
    } catch (e) {
      throw new Error(
        `wasmos:host/http: network error reading body: ${errText(e)}`
      );
    }
    const respHeaders = [];
    res.headers.forEach((value, name) => {
      respHeaders.push([name, new TextEncoder().encode(value)]);
    });
    return {
      status: res.status,
      headers: respHeaders,
      body: new Uint8Array(bodyBuf)
    };
  };
}
function enableHttpForJspi(options = {}) {
  const impl = makeJspiHttpFetch(options);
  const bundleOptions = { jspi: impl };
  return makeHostJsImports(bundleOptions);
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
    if (msg.includes("url") || msg.includes("parse") || msg.includes("invalid")) {
      return true;
    }
  }
  return false;
}
function errText(e) {
  if (e instanceof Error) return e.message;
  return String(e);
}
export {
  enableHttpForJspi,
  enableWebsocketForJspi,
  makeJspiHttpFetch,
  makeJspiWebsocketClose,
  makeJspiWebsocketOpen,
  makeJspiWebsocketRecv,
  makeJspiWebsocketSend
};
//# sourceMappingURL=jspi.js.map