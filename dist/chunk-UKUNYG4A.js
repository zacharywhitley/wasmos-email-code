import {
  makeHostJsImports
} from "./chunk-VYMKQ2FP.js";

// src/websocket-jspi.ts
function makeJspiWebsocketOpen(options = {}) {
  const Ctor = options.WebSocket ?? globalThis.WebSocket;
  if (typeof Ctor !== "function") {
    throw new Error(
      "wasmos:host/websocket: makeJspiWebsocketOpen needs a WebSocket constructor. Modern browsers, Node 22+, workerd, Deno, and Bun all ship one on globalThis; pass options.WebSocket to inject a mock (or the `ws` npm package on older Node)."
    );
  }
  const rejectOpen = options.rejectOpen;
  return async (url, subprotocols) => {
    if (rejectOpen) {
      const why = rejectOpen(url);
      if (why !== null && why !== void 0) {
        throw new Error(`wasmos:host/websocket: invalid-argument: ${why}`);
      }
    }
    let parsed;
    try {
      parsed = new URL(url);
    } catch (e) {
      throw new Error(
        `wasmos:host/websocket: invalid-argument: ${errText(e)}`
      );
    }
    if (parsed.protocol !== "ws:" && parsed.protocol !== "wss:") {
      throw new Error(
        `wasmos:host/websocket: invalid-argument: url must be ws: or wss:, got ${parsed.protocol}`
      );
    }
    let ws;
    try {
      ws = new Ctor(
        url,
        subprotocols && subprotocols.length > 0 ? [...subprotocols] : void 0
      );
    } catch (e) {
      throw new Error(
        `wasmos:host/websocket: invalid-argument: ${errText(e)}`
      );
    }
    try {
      ws.binaryType = "arraybuffer";
    } catch {
    }
    await new Promise((res, rej) => {
      const onOpen = () => {
        ws.removeEventListener("open", onOpen);
        ws.removeEventListener("error", onError);
        res();
      };
      const onError = (ev) => {
        ws.removeEventListener("open", onOpen);
        ws.removeEventListener("error", onError);
        rej(
          new Error(
            `wasmos:host/websocket: network error: ${extractErrorText(ev, "connect")}`
          )
        );
      };
      ws.addEventListener("open", onOpen);
      ws.addEventListener("error", onError);
    });
    const state = {
      ws,
      frameQueue: [],
      pendingRecvResolve: null,
      terminalError: null
    };
    ws.addEventListener("message", (ev) => {
      const frame = messageEventToFrame(ev);
      if (state.pendingRecvResolve) {
        const r = state.pendingRecvResolve;
        state.pendingRecvResolve = null;
        r({ frame });
      } else {
        state.frameQueue.push(frame);
      }
    });
    const terminate = (msg) => {
      if (state.terminalError) return;
      state.terminalError = new Error(msg);
      if (state.pendingRecvResolve) {
        const r = state.pendingRecvResolve;
        state.pendingRecvResolve = null;
        r({ err: state.terminalError });
      }
    };
    ws.addEventListener("close", (ev) => {
      const { code, reason } = extractCloseInfo(ev);
      terminate(
        `wasmos:host/websocket: connection closed (code=${code}${reason ? `, reason=${JSON.stringify(reason)}` : ""})`
      );
    });
    ws.addEventListener("error", (ev) => {
      terminate(
        `wasmos:host/websocket: network error: ${extractErrorText(ev, "transport")}`
      );
    });
    return makeJspiConnection(state);
  };
}
function makeJspiConnection(state) {
  return {
    async send(frame) {
      if (state.terminalError) throw state.terminalError;
      try {
        if (frame.tag === "text") state.ws.send(frame.val);
        else state.ws.send(frame.val);
      } catch (e) {
        throw new Error(
          `wasmos:host/websocket: network error on send: ${errText(e)}`
        );
      }
    },
    recv() {
      if (state.frameQueue.length > 0) {
        return Promise.resolve(state.frameQueue.shift());
      }
      if (state.terminalError) return Promise.reject(state.terminalError);
      if (state.pendingRecvResolve) {
        return Promise.reject(
          new Error(
            "wasmos:host/websocket: concurrent recv (should be impossible under a sync-shaped wasm caller)"
          )
        );
      }
      return new Promise((res, rej) => {
        state.pendingRecvResolve = (result) => {
          if (result.err) rej(result.err);
          else res(result.frame);
        };
      });
    },
    async close(code, reason) {
      try {
        state.ws.close(code, reason);
      } catch (e) {
        throw new Error(
          `wasmos:host/websocket: network error on close: ${errText(e)}`
        );
      }
    }
  };
}
function enableWebsocketForJspi(options = {}) {
  const open = makeJspiWebsocketOpen(options);
  const bundleOptions = { jspiWebsocket: open };
  return makeHostJsImports(bundleOptions);
}
function makeJspiWebsocketSend(conn) {
  return (frame) => conn.send(frame);
}
function makeJspiWebsocketRecv(conn) {
  return () => conn.recv();
}
function makeJspiWebsocketClose(conn) {
  return (code, reason) => conn.close(code, reason);
}
function messageEventToFrame(ev) {
  const data = typeof ev === "object" && ev !== null && "data" in ev ? ev.data : ev;
  if (typeof data === "string") return { tag: "text", val: data };
  if (data instanceof Uint8Array) {
    const copy = new Uint8Array(data.length);
    copy.set(data);
    return { tag: "binary", val: copy };
  }
  if (data instanceof ArrayBuffer) return { tag: "binary", val: new Uint8Array(data) };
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
function errText(e) {
  if (e instanceof Error) return e.message;
  return String(e);
}

export {
  makeJspiWebsocketOpen,
  enableWebsocketForJspi,
  makeJspiWebsocketSend,
  makeJspiWebsocketRecv,
  makeJspiWebsocketClose
};
//# sourceMappingURL=chunk-UKUNYG4A.js.map