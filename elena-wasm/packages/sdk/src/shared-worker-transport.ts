// SharedWorker capsule transport (PLAN.md §14.1 follow-up).
//
// The tab-side wire behind {@link WasmOSHandle}. Every call goes to a
// `SharedWorker` that hosts ONE runtime-guest per (origin,
// componentIdent) and multiplexes across every tab connected to it.
// Closes D-006's cross-tab clause structurally: two tabs opening
// `("counter-1", user-scope)` reach the SAME capsule-side instance
// because they reach the same runtime-guest — no demo-only relay.
//
// D-012 constrains the queueing shape: the host owns per-instance
// serialisation (the wasm-cm cross-instance-nesting guard invariant),
// and pre-empt-classified calls (`cancel-*`) bypass it — see the
// D-012 decision doc. The tab-side transport is a thin marshaller:
// requests carry RPC ids; the host echoes ids back; patch subscriptions
// arrive as unsolicited "patch" messages the tab reassembles into an
// AsyncIterable.
//
// Bootstrap: the tab constructs a `SharedWorker` on some URL the
// application controls (typical shape: an app-local file that calls
// `installSharedWorkerHost()` from `@wasmos/sdk/shared-worker-host`).
// The transport then sends `init` with the runtime-guest URL + the
// component-base URL; the host fetches the wasm bytes and caches
// them.

import type {
  CommandResult,
  MountRequest,
  PatchSet,
  ViewMetadata,
  ViewSnapshot,
  Version,
} from "@wasmos/protocol";

import type { CancelOptions, ViewConnection } from "./connection.js";
import { WasmOSError } from "./errors.js";
import type { CapsuleTransport } from "./transport.js";

/**
 * Options for {@link SharedWorkerTransport}. Callers construct the
 * `SharedWorker` themselves so the app's bundler can decide how the
 * host script URL is resolved (Vite's `new URL("./sw.mjs",
 * import.meta.url)` pattern is the canonical shape).
 */
export interface SharedWorkerTransportOptions {
  /**
   * A `SharedWorker` whose script calls
   * `installSharedWorkerHost({...})` from
   * `@wasmos/sdk/shared-worker-host`. All tabs pointing at the same
   * script URL share ONE worker instance (and thus one runtime-guest).
   */
  worker: SharedWorker;
  /**
   * URL the host fetches the runtime-guest wasm from. Same shape as
   * {@link WasmOSInitOptions} `runtimeGuestUrl` — the transport
   * forwards it verbatim on `init`.
   */
  runtimeGuestUrl: string;
  /**
   * URL prefix for component wasm blobs. The host concatenates
   * `{componentBaseUrl}{ident}.component.wasm` when a component ident
   * from a `MountRequest` needs fetching. Matches the shape of
   * {@link defaultComponentFetcher}.
   */
  componentBaseUrl: string;
}

/** Serialised message shapes travelling over the {@link SharedWorker}'s port. */
type HostRpcRequest =
  | { kind: "init"; runtimeGuestUrl: string; componentBaseUrl: string }
  | { kind: "open-session"; req: MountRequest }
  | { kind: "session-metadata"; sessionId: number }
  | { kind: "session-snapshot"; sessionId: number }
  | { kind: "session-command"; sessionId: number; cmd: unknown }
  | {
      kind: "session-cancel";
      sessionId: number;
      idempotencyKey: string;
      awaitGuestCancel: boolean;
    }
  | { kind: "session-resynchronize"; sessionId: number; since: Version }
  | { kind: "session-detach"; sessionId: number }
  | { kind: "session-dispose"; sessionId: number }
  | { kind: "session-subscribe"; sessionId: number; subId: number }
  | { kind: "session-unsubscribe"; subId: number }
  | { kind: "list-instances"; componentIdent: string }
  | { kind: "dump-trace"; componentIdent: string }
  | { kind: "shutdown" };

type HostRpcEnvelope =
  | { kind: "rpc"; id: number; req: HostRpcRequest }
  // Unsolicited push messages from the host.
  | { kind: "patch"; subId: number; patch: PatchSet }
  | { kind: "patch-end"; subId: number }
  | { kind: "patch-error"; subId: number; error: string };

type HostRpcResponse =
  | { kind: "rpc-ok"; id: number; result: unknown }
  | { kind: "rpc-err"; id: number; error: string }
  | HostRpcEnvelope;

/**
 * The SharedWorker capsule transport (PLAN.md §14.1). Closes D-006's
 * cross-tab clause structurally — the runtime-guest lives OUTSIDE the
 * tab. Behavioural surface is byte-for-byte
 * {@link CapsuleTransport}-compatible with {@link InPageTransport}; the
 * only observable difference to callers is that multi-tab attaches on
 * the same `(instance-name, scope)` genuinely share state.
 */
export class SharedWorkerTransport implements CapsuleTransport {
  private readonly worker: SharedWorker;
  private readonly port: MessagePort;
  private nextRpcId = 1;
  private readonly pending = new Map<
    number,
    { resolve: (value: unknown) => void; reject: (err: unknown) => void }
  >();
  private nextSubId = 1;
  private readonly subscribers = new Map<
    number,
    { push: (p: PatchSet) => void; end: () => void; error: (e: unknown) => void }
  >();
  private readonly initPromise: Promise<void>;
  private shutdownCalled = false;

  constructor(opts: SharedWorkerTransportOptions) {
    this.worker = opts.worker;
    this.port = this.worker.port;
    this.port.onmessage = (evt) => this.onMessage(evt.data as HostRpcResponse);
    this.port.start();
    // Ship the boot config as the very first request. Every other
    // op the host handles awaits `initDone` — callers who race
    // openSession against constructor return get a stable ordering.
    this.initPromise = this.rpc({
      kind: "init",
      runtimeGuestUrl: opts.runtimeGuestUrl,
      componentBaseUrl: opts.componentBaseUrl,
    }).then(() => undefined);
  }

  private ensureAlive(op: string): void {
    if (this.shutdownCalled) {
      throw new WasmOSError(
        `wasmos-browser: ${op} called after SharedWorkerTransport shutdown`,
      );
    }
  }

  private onMessage(msg: HostRpcResponse): void {
    if (msg.kind === "rpc-ok") {
      const p = this.pending.get(msg.id);
      if (!p) return;
      this.pending.delete(msg.id);
      p.resolve(msg.result);
      return;
    }
    if (msg.kind === "rpc-err") {
      const p = this.pending.get(msg.id);
      if (!p) return;
      this.pending.delete(msg.id);
      p.reject(new WasmOSError(`wasmos-browser: shared-worker host: ${msg.error}`));
      return;
    }
    if (msg.kind === "patch") {
      const sub = this.subscribers.get(msg.subId);
      if (sub) sub.push(msg.patch);
      return;
    }
    if (msg.kind === "patch-end") {
      const sub = this.subscribers.get(msg.subId);
      if (sub) {
        this.subscribers.delete(msg.subId);
        sub.end();
      }
      return;
    }
    if (msg.kind === "patch-error") {
      const sub = this.subscribers.get(msg.subId);
      if (sub) {
        this.subscribers.delete(msg.subId);
        sub.error(new WasmOSError(`wasmos-browser: patch stream: ${msg.error}`));
      }
      return;
    }
  }

  private rpc(req: HostRpcRequest): Promise<unknown> {
    const id = this.nextRpcId++;
    return new Promise<unknown>((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.port.postMessage({ kind: "rpc", id, req } as HostRpcEnvelope);
    });
  }

  async openSession(req: MountRequest): Promise<ViewConnection> {
    this.ensureAlive("openSession");
    await this.initPromise;
    const { sessionId, viewId } = (await this.rpc({
      kind: "open-session",
      req,
    })) as { sessionId: number; viewId: string };
    return new SharedWorkerViewConnection(this, sessionId, viewId);
  }

  async listInstances(componentIdent: string): Promise<string[]> {
    this.ensureAlive("listInstances");
    await this.initPromise;
    const res = (await this.rpc({
      kind: "list-instances",
      componentIdent,
    })) as { instances: string[] };
    return res.instances;
  }

  async dumpTrace(componentIdent: string): Promise<Uint8Array> {
    // Diagnostic; don't gate on shutdown — matches InPageTransport.
    await this.initPromise;
    const res = (await this.rpc({ kind: "dump-trace", componentIdent })) as {
      bytes: Uint8Array;
    };
    return res.bytes;
  }

  async shutdown(): Promise<void> {
    if (this.shutdownCalled) return;
    this.shutdownCalled = true;
    // Fail every pending RPC — the host's response can no longer
    // arrive coherently once we've torn down subscribers.
    for (const [, p] of this.pending) {
      p.reject(new WasmOSError("wasmos-browser: SharedWorkerTransport shutting down"));
    }
    this.pending.clear();
    for (const [, sub] of this.subscribers) {
      sub.end();
    }
    this.subscribers.clear();
    // Best-effort host teardown. If this errors the tab still tears
    // down its own state; the host's own tab-disconnect handler
    // takes care of the port.
    try {
      await this.rpc({ kind: "shutdown" });
    } catch {
      // Host may already be gone — swallow.
    }
    try {
      this.port.close();
    } catch {
      // Port may already be closed.
    }
  }

  // Internal seams the view-connection uses.

  /** Register a patch subscriber and return its subId. */
  _registerSubscriber(
    push: (p: PatchSet) => void,
    end: () => void,
    error: (e: unknown) => void,
  ): number {
    const subId = this.nextSubId++;
    this.subscribers.set(subId, { push, end, error });
    return subId;
  }

  /** Drop a patch subscriber (idempotent). */
  _dropSubscriber(subId: number): void {
    this.subscribers.delete(subId);
  }

  /** Escape hatch the view-connection uses for its own RPC calls. */
  _rpc(req: HostRpcRequest): Promise<unknown> {
    return this.rpc(req);
  }
}

/**
 * {@link ViewConnection} that routes every method over
 * {@link SharedWorkerTransport}'s port. Semantics mirror
 * {@link ViewConnectionImpl}; the difference is that inflight state
 * lives on the host side of the wire — the tab doesn't track its own
 * inflight map because cancel-command routes through the host's own
 * inflight registry.
 */
class SharedWorkerViewConnection implements ViewConnection {
  readonly viewId: string;
  private readonly transport: SharedWorkerTransport;
  private readonly sessionId: number;
  private disposed = false;
  private detached = false;

  constructor(
    transport: SharedWorkerTransport,
    sessionId: number,
    viewId: string,
  ) {
    this.transport = transport;
    this.sessionId = sessionId;
    this.viewId = viewId;
  }

  private ensureAlive(op: string): void {
    if (this.disposed) {
      throw new WasmOSError(
        `wasmos-browser: ${op} called on a disposed ViewConnection (view-id=${this.viewId})`,
      );
    }
  }

  async metadata(): Promise<ViewMetadata> {
    this.ensureAlive("metadata");
    const res = (await this.transport._rpc({
      kind: "session-metadata",
      sessionId: this.sessionId,
    })) as { metadata: ViewMetadata };
    return res.metadata;
  }

  async snapshot(): Promise<ViewSnapshot> {
    this.ensureAlive("snapshot");
    const res = (await this.transport._rpc({
      kind: "session-snapshot",
      sessionId: this.sessionId,
    })) as { snapshot: ViewSnapshot };
    return res.snapshot;
  }

  async command(cmd: unknown): Promise<CommandResult> {
    this.ensureAlive("command");
    const res = (await this.transport._rpc({
      kind: "session-command",
      sessionId: this.sessionId,
      cmd,
    })) as { result: CommandResult };
    return res.result;
  }

  async cancel(idempotencyKey: string, opts?: CancelOptions): Promise<boolean> {
    this.ensureAlive("cancel");
    const res = (await this.transport._rpc({
      kind: "session-cancel",
      sessionId: this.sessionId,
      idempotencyKey,
      awaitGuestCancel: opts?.awaitGuestCancel === true,
    })) as { ok: boolean };
    return res.ok;
  }

  async resynchronize(since: Version): Promise<ViewSnapshot> {
    this.ensureAlive("resynchronize");
    const res = (await this.transport._rpc({
      kind: "session-resynchronize",
      sessionId: this.sessionId,
      since,
    })) as { snapshot: ViewSnapshot };
    return res.snapshot;
  }

  async detach(): Promise<void> {
    this.ensureAlive("detach");
    if (this.detached) return;
    this.detached = true;
    await this.transport._rpc({
      kind: "session-detach",
      sessionId: this.sessionId,
    });
  }

  subscribePatches(): AsyncIterable<PatchSet> {
    this.ensureAlive("subscribePatches");
    const transport = this.transport;
    const sessionId = this.sessionId;
    // Adapter: push-based host events into a pull-based AsyncIterable.
    // Buffer patches that arrive before the consumer awaits `next()`;
    // resolve pending `next()` promises when patches arrive after.
    const buffer: PatchSet[] = [];
    let ended = false;
    let error: unknown = null;
    const waiters: Array<{
      resolve: (r: IteratorResult<PatchSet>) => void;
      reject: (e: unknown) => void;
    }> = [];
    const push = (p: PatchSet): void => {
      if (waiters.length > 0) {
        const w = waiters.shift()!;
        w.resolve({ value: p, done: false });
        return;
      }
      buffer.push(p);
    };
    const end = (): void => {
      ended = true;
      while (waiters.length > 0) {
        const w = waiters.shift()!;
        w.resolve({ value: undefined as unknown as PatchSet, done: true });
      }
    };
    const failed = (err: unknown): void => {
      error = err;
      ended = true;
      while (waiters.length > 0) {
        const w = waiters.shift()!;
        w.reject(err);
      }
    };
    const subId = transport._registerSubscriber(push, end, failed);
    // Tell the host to start streaming. If this rejects, we surface
    // on the iterator's first `next()` — fail() will have been called.
    void transport
      ._rpc({ kind: "session-subscribe", sessionId, subId })
      .catch((err) => {
        failed(err);
      });

    const cancel = async (): Promise<void> => {
      transport._dropSubscriber(subId);
      try {
        await transport._rpc({ kind: "session-unsubscribe", subId });
      } catch {
        // Best-effort; host may already be gone.
      }
    };

    const iterator: AsyncIterator<PatchSet> = {
      next(): Promise<IteratorResult<PatchSet>> {
        if (error !== null) return Promise.reject(error);
        if (buffer.length > 0) {
          return Promise.resolve({ value: buffer.shift()!, done: false });
        }
        if (ended) {
          return Promise.resolve({
            value: undefined as unknown as PatchSet,
            done: true,
          });
        }
        return new Promise<IteratorResult<PatchSet>>((resolve, reject) => {
          waiters.push({ resolve, reject });
        });
      },
      return(): Promise<IteratorResult<PatchSet>> {
        void cancel();
        ended = true;
        return Promise.resolve({
          value: undefined as unknown as PatchSet,
          done: true,
        });
      },
      throw(err: unknown): Promise<IteratorResult<PatchSet>> {
        void cancel();
        return Promise.reject(err);
      },
    };
    return {
      [Symbol.asyncIterator](): AsyncIterator<PatchSet> {
        return iterator;
      },
    };
  }

  [Symbol.dispose](): void {
    if (this.disposed) return;
    this.disposed = true;
    // Fire-and-forget; host handles teardown on its side.
    void this.transport._rpc({
      kind: "session-dispose",
      sessionId: this.sessionId,
    }).catch(() => {
      // Best-effort dispose.
    });
  }
}
