// Bridge browser-style `Request` / `Response` objects to the wasi:http
// types the axum component consumes.
//
// The axum guest reads the request body via IncomingBody → InputStream,
// so `serve()` awaits the WHATWG Request's body up front and hands
// the bytes to buildIncomingRequest. Response construction runs
// through ResponseOutparam.set inside handle(); once handle() returns,
// wstd has already written the full body into our OutgoingBody's
// OutputStream (every Pollable is always-ready, so the executor runs
// synchronously).

import {
  Fields,
  IncomingRequest,
  ResponseOutparam,
  extractResponse,
} from "./wasi-http.mjs";

/** Convert a WHATWG `Request` (or a plain `{method, url, headers}` object
 *  in Node) into a wasi:http IncomingRequest carrying its body bytes. */
export function buildIncomingRequest(request, bodyBytes) {
  const url = new URL(request.url);
  const method = wasiMethod(request.method);
  const scheme = wasiScheme(url.protocol);
  const authority = url.host || undefined;
  const pathWithQuery = url.pathname + (url.search || "");
  const headers = new Fields();
  if (request.headers && typeof request.headers.forEach === "function") {
    request.headers.forEach((value, name) => {
      headers.append(name, encodeHeaderValue(value));
    });
  } else if (request.headers && typeof request.headers === "object") {
    for (const [name, value] of Object.entries(request.headers)) {
      headers.append(name, encodeHeaderValue(value));
    }
  }
  return new IncomingRequest({
    method,
    pathWithQuery,
    scheme,
    authority,
    headers,
    body: bodyBytes || new Uint8Array(),
  });
}

/** Run the component's handle and convert its captured OutgoingResponse
 *  into a WHATWG `Response`. */
export async function serve(handler, request) {
  const bodyBytes = await readRequestBody(request);
  const req = buildIncomingRequest(request, bodyBytes);
  const out = new ResponseOutparam();
  handler.handle(req, out);
  const captured = extractResponse(out);
  if (!captured) {
    return new Response("wasmos handler produced no response", { status: 502 });
  }
  const headers = new Headers();
  for (const [name, valueBytes] of captured.headers) {
    // Header entries are `[string, list<u8>]` — decode the bytes as
    // UTF-8 so `Response` can canonicalise them.
    const bytes = valueBytes instanceof Uint8Array ? valueBytes : new Uint8Array(valueBytes);
    headers.append(name, new TextDecoder().decode(bytes));
  }
  return new Response(captured.body, { status: captured.status, headers });
}

async function readRequestBody(request) {
  if (!request || request.method === "GET" || request.method === "HEAD") {
    return new Uint8Array();
  }
  try {
    if (typeof request.arrayBuffer === "function") {
      const buf = await request.arrayBuffer();
      return new Uint8Array(buf);
    }
  } catch {
    // fall through
  }
  return new Uint8Array();
}

function wasiMethod(m) {
  const up = String(m || "GET").toUpperCase();
  switch (up) {
    case "GET":     return { tag: "get" };
    case "HEAD":    return { tag: "head" };
    case "POST":    return { tag: "post" };
    case "PUT":     return { tag: "put" };
    case "DELETE":  return { tag: "delete" };
    case "CONNECT": return { tag: "connect" };
    case "OPTIONS": return { tag: "options" };
    case "TRACE":   return { tag: "trace" };
    case "PATCH":   return { tag: "patch" };
    default:        return { tag: "other", val: up };
  }
}

function wasiScheme(protocol) {
  const p = String(protocol || "").replace(/:$/, "").toLowerCase();
  if (p === "http") return { tag: "HTTP" };
  if (p === "https") return { tag: "HTTPS" };
  return { tag: "other", val: p };
}

function encodeHeaderValue(v) {
  if (v instanceof Uint8Array) return v;
  return new TextEncoder().encode(String(v));
}
