// wasmos.http shim — talks to the `wasmos registry serve` control plane
// over HTTP+JSON. Same JS API shape the spec sketches:
//
//     const listener = await wasmosHttp.serve({ port: 8080 });
//     // hit http://localhost:8080/...
//     await listener.stop();
//
// The spec-mentioned `handler(request)` callback is not routed to user
// JS by the current registry — each listener runs a pre-built
// wasi:http/proxy component (see `wasmos-app-axum`, an axum Router).
// Passing `handler` is accepted but logged as unsupported.

const DEFAULT_REGISTRY = "http://localhost:9000";

async function fetchJson(url, init = {}) {
  const resp = await fetch(url, {
    ...init,
    headers: {
      "content-type": "application/json",
      ...(init.headers ?? {}),
    },
  });
  const text = await resp.text();
  let body;
  try { body = text.length ? JSON.parse(text) : null; }
  catch { body = { rawText: text }; }
  if (!resp.ok) {
    const detail = body?.error ?? text ?? resp.statusText;
    throw new Error(`${init.method ?? "GET"} ${url} → ${resp.status}: ${detail}`);
  }
  return { status: resp.status, body };
}

export function wasmosHttp({ registry = DEFAULT_REGISTRY } = {}) {
  const base = registry.replace(/\/+$/, "");
  return {
    /** Start a new HTTP listener via the registry. */
    async serve({ port, handler } = {}) {
      if (port == null) throw new Error("wasmosHttp.serve({ port }) is required");
      if (handler) {
        console.warn("wasmosHttp.serve: `handler` is not yet routed to user JS; the wasi:http/proxy component supplies routes.");
      }
      const { body } = await fetchJson(
        `${base}/services/http-server/listeners`,
        { method: "POST", body: JSON.stringify({ port }) },
      );
      return {
        id: body.id,
        port: body.port,
        stop: () => fetchJson(
          `${base}/services/http-server/listeners/${encodeURIComponent(body.id)}`,
          { method: "DELETE" },
        ).then(() => undefined),
      };
    },

    /** List all services registered under the wasmos runtime. */
    async services() {
      const { body } = await fetchJson(`${base}/services`);
      return body.services;
    },

    /** List active HTTP listeners. */
    async listeners() {
      const { body } = await fetchJson(`${base}/services/http-server/listeners`);
      return body.listeners;
    },
  };
}
