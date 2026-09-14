/// <reference lib="webworker" />
// SharedWorker host — runs INSIDE the SharedWorker global scope.
//
// The app's host script (a tiny wrapper module the tab passes to the
// `SharedWorker` constructor) calls {@link installSharedWorkerHost}.
// This module wires the RPC-over-`MessagePort` shape defined by
// {@link SharedWorkerTransport} to the underlying {@link InPageTransport}
// living inside the worker.
//
// Design (PLAN.md §14.1 + D-012):
// - ONE runtime-guest per (origin, componentIdent), managed by
//   {@link InPageTransport}. Multiple tabs get multiplexed onto it.
// - Per-instance dispatch queue is inherited from
//   {@link LiveInstance} `callChain` — the wasm-cm guard invariant
//   from D-012.
// - Pre-empt-classified calls (`cancel-*`) bypass the queue via the
//   D-009 route (`ViewConnection.cancel(key, { awaitGuestCancel })`
//   uses `dispatchPreempt` server-side; the wire cancel travels as its
//   own RPC opcode that the host resolves immediately without
//   awaiting outer commands).
// - Patch streams pump asynchronously onto every subscribed tab's
//   port. When the last tab drops its patch subscription for a
//   session, the host cancels the underlying `subscribePatches`
//   iterator; when the last tab detaches the session, the host tears
//   down the underlying ViewConnection.
//
// Only one `SharedWorker` instance ever exists per origin/URL under
// the browser's own SharedWorker semantics, so this file's module-
// level state is truly per-capsule.

import type { CancelOptions, ViewConnection } from "./connection.js";
import { WasmOSError } from "./errors.js";
import type { ComponentFetcher } from "./instantiate.js";
import { fetchRuntimeGuestBytes } from "./instantiate.js";
import { InPageTransport } from "./transport.js";

// Mirror of the RPC envelope declared in `shared-worker-transport.ts`.
// Keeping the union private on each side avoids a cross-file import
// dance for what's fundamentally an internal wire.
type HostRpcRequest =
  | { kind: "init"; runtimeGuestUrl: string; componentBaseUrl: string }
  | { kind: "open-session"; req: unknown }
  | { kind: "session-metadata"; sessionId: number }
  | { kind: "session-snapshot"; sessionId: number }
  | { kind: "session-command"; sessionId: number; cmd: unknown }
  | {
      kind: "session-cancel";
      sessionId: number;
      idempotencyKey: string;
      awaitGuestCancel: boolean;
    }
  | { kind: "session-resynchronize"; sessionId: number; since: unknown }
  | { kind: "session-detach"; sessionId: number }
  | { kind: "session-dispose"; sessionId: number }
  | { kind: "session-subscribe"; sessionId: number; subId: number }
  | { kind: "session-unsubscribe"; subId: number }
  | { kind: "list-instances"; componentIdent: string }
  | { kind: "dump-trace"; componentIdent: string }
  | { kind: "shutdown" };

type HostRpcEnvelope =
  | { kind: "rpc"; id: number; req: HostRpcRequest }
  | { kind: "rpc-ok"; id: number; result: unknown }
  | { kind: "rpc-err"; id: number; error: string }
  | { kind: "patch"; subId: number; patch: unknown }
  | { kind: "patch-end"; subId: number }
  | { kind: "patch-error"; subId: number; error: string };

/** Per-session bookkeeping the host maintains. */
interface SessionRecord {
  conn: ViewConnection;
  // Each port has its own subId when it subscribes; when the last
  // port disconnects its subscription, the pumper is cancelled.
  subscribers: Map<number, { port: MessagePort; abort: AbortController }>;
  // The underlying subscribePatches iterator is opened lazily on
  // the first subscribe request — one iterator per session, fanned
  // out to every subscriber's port.
  pumper: {
    abort: AbortController;
    // Kept so a late subscriber that arrives BEFORE the first patch
    // doesn't need to open a second iterator.
    refCount: number;
  } | null;
}

/** Options for {@link installSharedWorkerHost}. */
export interface SharedWorkerHostOptions {
  /**
   * Optional component fetcher override. Default fetches
   * `{componentBaseUrl}{ident}.component.wasm` where
   * `componentBaseUrl` comes from the tab's `init` RPC.
   *
   * Override when the host needs to resolve components from a
   * non-URL source (an in-worker cache, a signed-URL scheme, etc.).
   */
  componentFetcher?: (
    ident: string,
    componentBaseUrl: string,
  ) => Promise<Uint8Array>;
}

/**
 * Install the SharedWorker capsule host. Called ONCE per SharedWorker
 * lifecycle (from the host script the tab passes to the `SharedWorker`
 * constructor). Idempotent — re-installation is a no-op.
 */
export function installSharedWorkerHost(
  opts: SharedWorkerHostOptions = {},
): void {
  const scope = self as unknown as SharedWorkerGlobalScope;
  if (installed) return;
  installed = true;

  const state: HostState = {
    transport: null,
    transportBoot: null,
    initConfig: null,
    sessions: new Map(),
    nextSessionId: 1,
    componentFetcherOverride: opts.componentFetcher ?? null,
  };

  scope.onconnect = (evt: MessageEvent) => {
    const port = evt.ports[0];
    if (!port) return;
    port.onmessage = (msg) => {
      const envelope = msg.data as HostRpcEnvelope;
      if (envelope.kind !== "rpc") return;
      void handleRpc(state, port, envelope.id, envelope.req);
    };
    port.start();
  };
}
let installed = false;

interface HostState {
  transport: InPageTransport | null;
  transportBoot: Promise<InPageTransport> | null;
  initConfig: { runtimeGuestUrl: string; componentBaseUrl: string } | null;
  sessions: Map<number, SessionRecord>;
  nextSessionId: number;
  componentFetcherOverride:
    | ((ident: string, componentBaseUrl: string) => Promise<Uint8Array>)
    | null;
}

function sendOk(port: MessagePort, id: number, result: unknown): void {
  port.postMessage({ kind: "rpc-ok", id, result } as HostRpcEnvelope);
}

function sendErr(port: MessagePort, id: number, error: unknown): void {
  const msg = error instanceof Error ? error.message : String(error);
  port.postMessage({ kind: "rpc-err", id, error: msg } as HostRpcEnvelope);
}

async function ensureTransport(state: HostState): Promise<InPageTransport> {
  if (state.transport) return state.transport;
  if (!state.transportBoot) {
    throw new WasmOSError(
      "shared-worker-host: op before init — send { kind: 'init' } first",
    );
  }
  return await state.transportBoot;
}

async function handleRpc(
  state: HostState,
  port: MessagePort,
  id: number,
  req: HostRpcRequest,
): Promise<void> {
  try {
    switch (req.kind) {
      case "init": {
        // First init wins — subsequent tabs' init calls just wait
        // for the existing boot to complete and no-op.
        if (state.initConfig === null) {
          state.initConfig = {
            runtimeGuestUrl: req.runtimeGuestUrl,
            componentBaseUrl: req.componentBaseUrl,
          };
          const componentFetcher: ComponentFetcher = state
            .componentFetcherOverride
            ? (ident) =>
                state.componentFetcherOverride!(ident, req.componentBaseUrl)
            : async (ident) => {
                const url = `${req.componentBaseUrl}${ident}.component.wasm`;
                const res = await fetch(url);
                if (!res.ok) {
                  throw new WasmOSError(
                    `shared-worker-host: componentFetcher: failed to fetch ${url}: ${res.status}`,
                  );
                }
                return new Uint8Array(await res.arrayBuffer());
              };
          state.transportBoot = (async () => {
            const runtimeGuestBytes = await fetchRuntimeGuestBytes(
              req.runtimeGuestUrl,
            );
            const transport = new InPageTransport({
              runtimeGuestBytes,
              componentFetcher,
            });
            state.transport = transport;
            return transport;
          })();
        }
        // Await settlement (success OR failure — a repeat init should
        // observe the same result the first-init caller did).
        await state.transportBoot;
        sendOk(port, id, {});
        return;
      }
      case "open-session": {
        const transport = await ensureTransport(state);
        const conn = await transport.openSession(
          // The type from the wire is unknown; the runtime is what
          // enforces MountRequest shape at the wasm boundary.
          req.req as Parameters<InPageTransport["openSession"]>[0],
        );
        const sessionId = state.nextSessionId++;
        state.sessions.set(sessionId, {
          conn,
          subscribers: new Map(),
          pumper: null,
        });
        sendOk(port, id, { sessionId, viewId: conn.viewId });
        return;
      }
      case "session-metadata": {
        const rec = requireSession(state, req.sessionId);
        const metadata = await rec.conn.metadata();
        sendOk(port, id, { metadata });
        return;
      }
      case "session-snapshot": {
        const rec = requireSession(state, req.sessionId);
        const snapshot = await rec.conn.snapshot();
        sendOk(port, id, { snapshot });
        return;
      }
      case "session-command": {
        const rec = requireSession(state, req.sessionId);
        const result = await rec.conn.command(
          req.cmd as Parameters<ViewConnection["command"]>[0],
        );
        sendOk(port, id, { result });
        return;
      }
      case "session-cancel": {
        const rec = requireSession(state, req.sessionId);
        const cancelOpts: CancelOptions = {
          awaitGuestCancel: req.awaitGuestCancel,
        };
        const ok = await rec.conn.cancel(req.idempotencyKey, cancelOpts);
        sendOk(port, id, { ok });
        return;
      }
      case "session-resynchronize": {
        const rec = requireSession(state, req.sessionId);
        const snapshot = await rec.conn.resynchronize(
          req.since as Parameters<ViewConnection["resynchronize"]>[0],
        );
        sendOk(port, id, { snapshot });
        return;
      }
      case "session-detach": {
        const rec = requireSession(state, req.sessionId);
        // Cancel any live pumper before detach so no stale patch
        // arrives after the tab expects the wire down.
        if (rec.pumper) {
          rec.pumper.abort.abort();
          rec.pumper = null;
        }
        await rec.conn.detach();
        state.sessions.delete(req.sessionId);
        sendOk(port, id, { ok: true });
        return;
      }
      case "session-dispose": {
        const rec = state.sessions.get(req.sessionId);
        if (rec) {
          if (rec.pumper) {
            rec.pumper.abort.abort();
            rec.pumper = null;
          }
          try {
            rec.conn[Symbol.dispose]();
          } catch {
            // best-effort dispose.
          }
          state.sessions.delete(req.sessionId);
        }
        sendOk(port, id, { ok: true });
        return;
      }
      case "session-subscribe": {
        const rec = requireSession(state, req.sessionId);
        subscribeSession(rec, port, req.subId);
        sendOk(port, id, { ok: true });
        return;
      }
      case "session-unsubscribe": {
        // subId space is per-tab; find the session that owns it.
        for (const rec of state.sessions.values()) {
          const found = rec.subscribers.get(req.subId);
          if (!found) continue;
          found.abort.abort();
          rec.subscribers.delete(req.subId);
          if (rec.subscribers.size === 0 && rec.pumper) {
            rec.pumper.abort.abort();
            rec.pumper = null;
          }
          break;
        }
        sendOk(port, id, { ok: true });
        return;
      }
      case "list-instances": {
        const transport = await ensureTransport(state);
        const instances = await transport.listInstances(req.componentIdent);
        sendOk(port, id, { instances });
        return;
      }
      case "dump-trace": {
        const transport = await ensureTransport(state);
        const bytes = await transport.dumpTrace(req.componentIdent);
        sendOk(port, id, { bytes });
        return;
      }
      case "shutdown": {
        // Tear down every live session, then the transport. Other
        // connected tabs receive `rpc-err` on any inflight call and
        // will notice their subscribers ending.
        for (const rec of state.sessions.values()) {
          if (rec.pumper) rec.pumper.abort.abort();
          try {
            rec.conn[Symbol.dispose]();
          } catch {
            // best-effort.
          }
        }
        state.sessions.clear();
        if (state.transport) {
          try {
            await state.transport.shutdown();
          } catch {
            // best-effort.
          }
          state.transport = null;
          state.transportBoot = null;
          state.initConfig = null;
        }
        sendOk(port, id, { ok: true });
        return;
      }
    }
  } catch (err) {
    sendErr(port, id, err);
  }
}

function requireSession(state: HostState, sessionId: number): SessionRecord {
  const rec = state.sessions.get(sessionId);
  if (!rec) {
    throw new WasmOSError(
      `shared-worker-host: unknown sessionId=${sessionId} — was it detached?`,
    );
  }
  return rec;
}

function subscribeSession(
  rec: SessionRecord,
  port: MessagePort,
  subId: number,
): void {
  const abort = new AbortController();
  rec.subscribers.set(subId, { port, abort });
  // If a pumper is already running, the incoming subscriber will
  // just get patches from the next `next()` iteration. If not, we
  // start one now.
  if (rec.pumper !== null) {
    rec.pumper.refCount += 1;
    return;
  }
  const pumperAbort = new AbortController();
  rec.pumper = { abort: pumperAbort, refCount: 1 };
  void runPumper(rec, pumperAbort.signal);
}

async function runPumper(
  rec: SessionRecord,
  signal: AbortSignal,
): Promise<void> {
  try {
    for await (const patch of rec.conn.subscribePatches()) {
      if (signal.aborted) return;
      // Fan out to every current subscriber.
      for (const [subId, sub] of rec.subscribers) {
        if (sub.abort.signal.aborted) continue;
        try {
          sub.port.postMessage({
            kind: "patch",
            subId,
            patch,
          } as HostRpcEnvelope);
        } catch {
          // Peer port gone — drop this subscriber.
          rec.subscribers.delete(subId);
        }
      }
      if (rec.subscribers.size === 0) return;
    }
    // Stream ended naturally — tell every subscriber.
    for (const [subId, sub] of rec.subscribers) {
      try {
        sub.port.postMessage({ kind: "patch-end", subId } as HostRpcEnvelope);
      } catch {
        // peer gone.
      }
    }
    rec.subscribers.clear();
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    for (const [subId, sub] of rec.subscribers) {
      try {
        sub.port.postMessage({
          kind: "patch-error",
          subId,
          error: msg,
        } as HostRpcEnvelope);
      } catch {
        // peer gone.
      }
    }
    rec.subscribers.clear();
  } finally {
    if (rec.pumper && rec.pumper.abort.signal === signal) {
      rec.pumper = null;
    }
  }
}
