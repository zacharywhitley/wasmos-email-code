// Cloudflare Worker entrypoint for the wasmos-daemon container adapter.
//
// This is intentionally thin: the Worker's job is to (a) route incoming
// HTTP requests to a container instance and (b) hand off the request
// bytestream unchanged. All auth (capability-authority token check),
// audit logging, and RPC dispatch happens *inside* the daemon.
//
// The `Authorization: Bearer <token>` header the caller sends is passed
// through end-to-end (Worker -> container's socat TCP :8080 -> daemon's
// Unix socket). This is a G3-arc invariant: capability tokens are the
// sole authorization mechanism once the request leaves the OS's UDS
// peer-uid check.
//
// A parallel surface — the `/platform/*` routes — is served by the
// Worker itself (NOT forwarded to the container). Those routes expose
// the Cloudflare-native bindings (R2, KV, DO) to the daemon, which
// cannot reach those bindings directly (Rust code inside the container
// has no `env.MY_BUCKET.get(...)` handle). See the sibling
// `wasmos-platform-cloudflare` crate for the client the daemon uses to
// hit these routes. Wire shape is documented on that crate's
// `r2.rs` / `kv.rs` / `durable_object.rs` modules.

import { Container, getContainer } from "@cloudflare/containers";

// The `env` shape the Worker + Container methods see.
//
// Only the container DO binding is required today. The R2 / KV / DO
// bindings are OPTIONAL — an operator adds them to `wrangler.jsonc`
// when they need the corresponding capability, and the daemon's
// `wasmos-platform-cloudflare` config lists exactly the ones the
// operator opted into. Missing bindings surface as 404 from
// `/platform/*`; the daemon's Provider rows are only emitted for the
// bindings the operator configured, so a healthy deploy never hits the
// 404 path.
//
// Bindings arrive as indexed properties (`env[bindingName]`) — the
// `[binding: string]: unknown` catch-all makes that access typecheck
// without forcing every operator to enumerate their bindings in this
// interface.
export interface Env {
  WASMOS_DAEMON: DurableObjectNamespace<WasmosDaemonContainer>;
  // R2 / KV / DO bindings are looked up by name via `env[binding]`.
  // See `wrangler.jsonc` for the (commented-out) template values.
  [binding: string]: unknown;
}

/**
 * Container-enabled Durable Object wrapping the wasmos-daemon.
 *
 * Extends `Container` from @cloudflare/containers, which itself extends
 * `DurableObject`. CF instantiates one of these per unique DO id (the
 * caller controls the id via `getContainer(binding, name)`). Each
 * instance boots one VM running our image.
 */
export class WasmosDaemonContainer extends Container<Env> {
  /**
   * TCP port the container listens on. Must match the socat listener
   * in `entrypoint.sh` (WASMOS_CF_TCP_PORT). CF's `containerFetch`
   * connects to `http://<container-vm-ip>:defaultPort`.
   */
  defaultPort = 8080;

  /**
   * Sleep the instance after 10 minutes of no incoming requests. The
   * daemon's in-memory state (loaded components, active sessions) is
   * lost when this happens; the audit log persists because it's on a
   * SQLite file, but that file lives on the container's ephemeral
   * volume so it's *not* actually durable across sleeps.
   *
   * If a workload needs cross-sleep persistence, mount the audit DB
   * onto the DO's SQLite storage via a companion binding — that's an
   * F2-follow-up, not part of F2.
   */
  sleepAfter = "10m";

  /**
   * Health probe path CF uses to decide the container is ready. The
   * daemon's HTTP surface exposes `GET /` as a no-auth health endpoint
   * returning `{"status":"ok","runtime":{...}}`. Format:
   * `<host>:<port><path>` — CF hits this over the container-side loopback.
   */
  pingEndpoint = "localhost:8080/";

  /**
   * Container-side environment variables. The image's Dockerfile
   * already sets sensible defaults (WASMOS_SOCKET, XDG_RUNTIME_DIR,
   * WASMOS_AUDIT_STORAGE_PATH); nothing to override here today.
   *
   * If a deployment needs per-instance daemon config (e.g. a specific
   * session TTL, a custom audit key), inject it here and access it in
   * the entrypoint via `$WASMOS_*`.
   */
  envVars = {};

  // We deliberately do NOT override `fetch` — the default implementation
  // in the Container base class forwards to `containerFetch(request)`,
  // which proxies the request as-is (method, path, query, headers, body).
  // That's exactly what we want: the Authorization header rides along,
  // the daemon handles routing/auth/audit inside.
}

/**
 * Worker entrypoint. Every incoming request is routed either to a
 * container instance (default) or to one of the `/platform/*` local
 * handlers that expose R2/KV/DO to the daemon.
 *
 * Instance-selection strategy for container routing:
 *   - Currently a single "primary" instance (name: "primary"). This
 *     keeps things simple for early testing — one container, one audit
 *     stream, one set of loaded components.
 *   - Multi-instance deployments (per-tenant containers, one per
 *     session-id, etc.) should compute the name from a request header
 *     or the URL path. See the CF docs for load-balancing patterns:
 *     https://developers.cloudflare.com/containers/get-started/#routing-to-containers
 */
export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);
    if (url.pathname.startsWith("/platform/")) {
      return handlePlatformRequest(request, env, url);
    }
    const stub = getContainer(env.WASMOS_DAEMON, "primary");
    return stub.fetch(request);
  },
} satisfies ExportedHandler<Env>;

// ---------------------------------------------------------------------
// Platform routes — served by the Worker itself, not the container.
// ---------------------------------------------------------------------
//
// Route grammar:
//
//   /platform/r2/{binding}/{key}      GET  / PUT / DELETE
//   /platform/r2/{binding}?prefix=X   GET                     (list)
//   /platform/kv/{binding}/{key}      GET  / PUT / DELETE
//   /platform/kv/{binding}?prefix=X   GET                     (list)
//   /platform/do/{binding}/{id}       POST                    (fetch)
//
// The `{binding}` segment names an env binding (`MY_BUCKET`, `MY_KV`,
// `MY_DO`); the Worker looks it up via `env[binding]`. Missing
// bindings return 404 — this is not an error state in itself (the
// daemon's `wasmos-platform-cloudflare` config decides which bindings
// to advertise as Provider rows; a route that returns 404 means the
// operator forgot to add the binding to `wrangler.jsonc`).
//
// Response shapes match what `wasmos-platform-cloudflare::transport`
// expects. Any change here MUST be mirrored in that crate's per-module
// wire-shape tables.

async function handlePlatformRequest(
  request: Request,
  env: Env,
  url: URL,
): Promise<Response> {
  // Path split: ["", "platform", segment, binding, ...rest]
  const parts = url.pathname.split("/");
  if (parts.length < 4) {
    return jsonError(400, "bad platform path");
  }
  const [, , segment, binding, ...rest] = parts;
  const key = rest.length > 0 ? rest.map(decodeURIComponent).join("/") : null;

  const bindingValue = env[binding];
  if (bindingValue === undefined || bindingValue === null) {
    return jsonError(
      404,
      `binding ${JSON.stringify(binding)} is not present in wrangler.jsonc`,
    );
  }

  try {
    switch (segment) {
      case "r2":
        return await handleR2(request, bindingValue as R2Bucket, key, url);
      case "kv":
        return await handleKv(request, bindingValue as KVNamespace, key, url);
      case "do":
        return await handleDo(
          request,
          bindingValue as DurableObjectNamespace,
          key,
        );
      default:
        return jsonError(404, `unknown platform segment ${JSON.stringify(segment)}`);
    }
  } catch (err) {
    // A CF binding call throwing is either a transient runtime error
    // (surface as 502 so the daemon's typed error path sees it as
    // "worker responded with error") or a shape mismatch (500). Don't
    // leak the raw message to the client — log via `console.error` so
    // it lands in `wrangler tail`.
    console.error(`platform ${url.pathname} threw:`, err);
    return jsonError(502, "platform binding call failed");
  }
}

async function handleR2(
  request: Request,
  bucket: R2Bucket,
  key: string | null,
  url: URL,
): Promise<Response> {
  if (key === null) {
    // Bucket-scoped ops — only list today.
    if (request.method !== "GET") {
      return jsonError(405, "list requires GET");
    }
    const prefix = url.searchParams.get("prefix") ?? undefined;
    const listing = await bucket.list({ prefix });
    return json({
      keys: listing.objects.map((o) => o.key),
      truncated: listing.truncated,
    });
  }
  switch (request.method) {
    case "GET": {
      const obj = await bucket.get(key);
      if (obj === null) {
        return json({ present: false });
      }
      const bytes = new Uint8Array(await obj.arrayBuffer());
      return json({ present: true, value_base64: encodeBase64(bytes) });
    }
    case "PUT": {
      // Forward the request body straight into R2 — no base64 hop on
      // the put path, because R2's `put` accepts a ReadableStream and
      // we already have one on `request.body`.
      await bucket.put(key, request.body ?? new Uint8Array());
      return new Response(null, { status: 204 });
    }
    case "DELETE": {
      await bucket.delete(key);
      return new Response(null, { status: 204 });
    }
    default:
      return jsonError(405, `method ${request.method} not allowed on r2 key`);
  }
}

async function handleKv(
  request: Request,
  ns: KVNamespace,
  key: string | null,
  url: URL,
): Promise<Response> {
  if (key === null) {
    if (request.method !== "GET") {
      return jsonError(405, "list requires GET");
    }
    const prefix = url.searchParams.get("prefix") ?? undefined;
    const limitRaw = url.searchParams.get("limit");
    // CF's KV list caps at 1000 per call — passing an out-of-range
    // limit surfaces as a CF-side error; we don't validate locally.
    const limit = limitRaw !== null ? Number.parseInt(limitRaw, 10) : undefined;
    const listing = await ns.list({ prefix, limit });
    // CF's KV list returns `{ keys: [{name, expiration?, metadata?}], list_complete, cursor? }`.
    // The daemon's client only needs the key names, so flatten here.
    const body: Record<string, unknown> = {
      keys: listing.keys.map((k) => k.name),
      list_complete: listing.list_complete,
    };
    if (!listing.list_complete && "cursor" in listing && listing.cursor) {
      body.cursor = listing.cursor;
    }
    return json(body);
  }
  switch (request.method) {
    case "GET": {
      // arrayBuffer preserves raw bytes — the "text" variant would
      // mangle non-UTF-8 payloads that the daemon's put path is
      // perfectly happy to store.
      const value = await ns.get(key, "arrayBuffer");
      if (value === null) {
        return json({ present: false });
      }
      return json({
        present: true,
        value_base64: encodeBase64(new Uint8Array(value)),
      });
    }
    case "PUT": {
      const bytes = new Uint8Array(await request.arrayBuffer());
      const ttlRaw = url.searchParams.get("ttl");
      // Only add the expirationTtl option when explicitly provided —
      // KV rejects a call that includes an `expirationTtl` below 60s,
      // and we want the "no TTL" case to hit KV's own default path.
      const opts =
        ttlRaw !== null
          ? { expirationTtl: Number.parseInt(ttlRaw, 10) }
          : undefined;
      await ns.put(key, bytes, opts);
      return new Response(null, { status: 204 });
    }
    case "DELETE": {
      await ns.delete(key);
      return new Response(null, { status: 204 });
    }
    default:
      return jsonError(405, `method ${request.method} not allowed on kv key`);
  }
}

async function handleDo(
  request: Request,
  ns: DurableObjectNamespace,
  id: string | null,
): Promise<Response> {
  if (id === null) {
    return jsonError(400, "durable-object route requires an id segment");
  }
  if (request.method !== "POST") {
    return jsonError(405, "durable-object fetch requires POST");
  }
  // The DO envelope is small and JSON-shaped — no streaming concern.
  const envelope = (await request.json()) as {
    method: string;
    path: string;
    body_base64?: string;
  };
  const doId = ns.idFromName(id);
  const stub = ns.get(doId);

  // Build the synthetic Request the DO's fetch handler will see. The
  // origin here is arbitrary — DO fetch handlers only look at the
  // pathname and (optionally) the query.
  const bodyBytes = envelope.body_base64
    ? decodeBase64(envelope.body_base64)
    : undefined;
  const doReq = new Request(`http://do${envelope.path}`, {
    method: envelope.method,
    body: bodyBytes,
  });

  const doResp = await stub.fetch(doReq);
  const doBody = new Uint8Array(await doResp.arrayBuffer());
  return json({
    status: doResp.status,
    body_base64: encodeBase64(doBody),
  });
}

// ---------------------------------------------------------------------
// Utility helpers.
// ---------------------------------------------------------------------

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function jsonError(status: number, message: string): Response {
  return json({ error: message }, status);
}

// Base64 encode/decode helpers — the wire format uses base64 for byte
// payloads because JSON has no native byte type. Workers runtime has
// `btoa`/`atob`, but those only handle Latin-1 strings, so we bridge
// through binary-safe chunked encoding.

function encodeBase64(bytes: Uint8Array): string {
  // btoa needs a Latin-1 string, so map bytes 1:1. Chunk to keep
  // stack frame size bounded on large payloads (KV allows up to 25 MiB
  // values, R2 up to 5 TiB — the latter would never fit here, but a
  // few-MiB KV value is realistic).
  let s = "";
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    s += String.fromCharCode.apply(
      null,
      Array.from(bytes.subarray(i, i + CHUNK)),
    );
  }
  return btoa(s);
}

function decodeBase64(s: string): Uint8Array {
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}
