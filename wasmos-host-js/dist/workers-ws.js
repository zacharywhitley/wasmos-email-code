import {
  makeJspiWebsocketOpen
} from "./chunk-SBZAPDIJ.js";
import {
  makeHostJsImports
} from "./chunk-3JQWMNR3.js";
import "./chunk-Y2F37U4L.js";

// src/websocket-workers.ts
function enableWebsocketForJspiWorkers(options = {}) {
  const open = makeWorkersWebsocketOpen(options);
  const bundleOptions = { jspiWebsocket: open };
  return makeHostJsImports(bundleOptions);
}
function enableWebsocketForDurableObject(state, options = {}) {
  const bundle = enableWebsocketForJspiWorkers(options);
  const ws = bundle["wasmos:host/websocket"];
  if (ws) {
    Object.defineProperty(ws, DO_STATE_SLOT, {
      value: state,
      enumerable: false,
      writable: false,
      configurable: true
    });
  }
  return bundle;
}
var DO_STATE_SLOT = /* @__PURE__ */ Symbol.for(
  "@tegmentum/wasmos-host-js/workers/do-state"
);
function makeWorkersWebsocketOpen(options = {}) {
  const inner = makeJspiWebsocketOpen(options);
  const hook = options.onOutgoingSubrequest;
  if (!hook) return inner;
  return async (url, subprotocols, headers) => {
    let parsed;
    try {
      parsed = new URL(url);
    } catch (e) {
      return inner(url, subprotocols, headers);
    }
    if (parsed.protocol !== "ws:" && parsed.protocol !== "wss:") {
      return inner(url, subprotocols, headers);
    }
    if (options.rejectOpen) {
      const why = options.rejectOpen(url);
      if (why !== null && why !== void 0) {
        return inner(url, subprotocols, headers);
      }
    }
    try {
      hook(url);
    } catch (e) {
      throw new Error(
        `wasmos:host/websocket: invalid-argument: subrequest hook rejected: ${e instanceof Error ? e.message : String(e)}`
      );
    }
    return inner(url, subprotocols, headers);
  };
}
export {
  DO_STATE_SLOT,
  enableWebsocketForDurableObject,
  enableWebsocketForJspiWorkers,
  makeWorkersWebsocketOpen
};
//# sourceMappingURL=workers-ws.js.map