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

import { Container, getContainer } from "@cloudflare/containers";

// The `env` shape the Worker + Container methods see. Kept minimal —
// there are no secret bindings today; the daemon's bootstrap token is
// generated *inside* the container's ephemeral FS, not injected from the
// Worker env.
export interface Env {
  WASMOS_DAEMON: DurableObjectNamespace<WasmosDaemonContainer>;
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
 * Worker entrypoint. Every incoming request is forwarded to a container
 * instance.
 *
 * Instance-selection strategy:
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
    const stub = getContainer(env.WASMOS_DAEMON, "primary");
    return stub.fetch(request);
  },
} satisfies ExportedHandler<Env>;
