// One booted runtime-guest + its mounted view sessions.

import type {
  MountRequest,
  ResumeDescriptor,
  ViewParameter,
} from "@wasmos/protocol";
import { hashSnapshot, isResumeDescriptor } from "@wasmos/protocol";
// eslint-disable-next-line @typescript-eslint/ban-ts-comment
// @ts-ignore — generated .mjs; typed via .d.mts sibling
import { mount } from "@wasmos/protocol/client";

import { WasmOSError } from "./errors.js";
import type { ComponentFetcher, LiveInstance } from "./instantiate.js";
import {
  bootAndLoad,
  DEFAULT_RUNTIME_GUEST_URL,
  defaultComponentFetcher,
  fetchRuntimeGuestBytes,
} from "./instantiate.js";
import type { ViewConnection } from "./connection.js";
import { ViewConnectionImpl } from "./connection.js";

const INTERFACE = "wasmos:ui/reactive-view@0.1.0";

export interface WasmOSInitOptions {
  runtimeGuestUrl?: string;
  runtimeGuestBytes?: Uint8Array;
  componentFetcher?: ComponentFetcher;
}

/**
 * D-004 / PLAN.md §11: a resume request re-attaches an existing view
 * session by handing the guest a continuation descriptor rather than
 * minting a fresh session. The descriptor is opaque to the SDK — the
 * capsule/guest defines its shape; today the counter guest uses
 * `resume:<instance-name>`, real capsules will use signed tokens
 * (Phase 4 continuity descriptors from wasmos:continuity).
 *
 * The other fields mirror `MountRequest` because the guest needs the
 * same routing information whether the caller is minting or resuming:
 * `component` names the wasm to load, `projection` selects the view
 * shape, `parameters` may still apply (e.g. resume-time overrides).
 * `instanceName` remains a caller hint — the guest is the sole
 * authority on whether it is honoured versus derived from the
 * continuation.
 */
export interface ResumeViewRequest {
  component: string;
  projection: string;
  continuation: string;
  parameters?: ViewParameter[];
  instanceName?: string;
}

/**
 * Optional knobs for `hydrate` / `hydrateIdempotent`. Default
 * behavior is unchanged; every field is opt-in.
 *
 * `verifySnapshotHash` (default `false`): after opening the view
 * session, fetch a fresh `snapshot()` from the guest, compute its
 * canonical SHA-256, and compare against `descriptor.snapshotHash`.
 * On mismatch, either throw or call `onDivergence`. This is a
 * dev-mode divergence detector — the snapshot round-trip it costs
 * is EXACTLY what hydrate exists to skip, so keep it off in
 * production. When the descriptor lacks a `snapshotHash` and this
 * flag is set, verification is skipped and a warning is emitted via
 * `onDivergence({ kind: "hash-missing" })`.
 *
 * `onDivergence` (default: throw on mismatch): custom handler. If
 * unset, a mismatch throws `WasmOSError`; when set, control passes
 * to the handler and hydrate resolves normally.
 */
export interface HydrateOptions {
  verifySnapshotHash?: boolean;
  onDivergence?: (info: HydrateDivergence) => void;
}

export type HydrateDivergence =
  | {
      kind: "hash-mismatch";
      expected: string;
      actual: string;
    }
  | {
      kind: "hash-missing";
    };

export interface WasmOSHandle {
  /**
   * Mount a fresh view session against the guest.
   *
   * D-006: pass `req.instanceName` to route to a named capsule-side
   * instance (first caller creates, subsequent callers on the same
   * name share state via broadcast — see the counter guest's
   * registry for the shape). Omit `instanceName` (or leave it
   * `undefined`) for a fresh anonymous instance — the capsule
   * mints an auto-generated name (`anon-N` in the counter guest)
   * for its own bookkeeping; the caller never sees it.
   *
   * For adapters that want mount-request idempotency across React
   * StrictMode / HMR / route re-mount, use `mountViewIdempotent`
   * instead — it coalesces repeat mounts on the same key.
   */
  mountView(req: MountRequest): Promise<ViewConnection>;
  /**
   * D-005: coalesces concurrent and repeat mounts on the same key.
   * Returns the same ViewConnection to every caller holding the key,
   * refcount incremented per call. Callers release via detach() or
   * Symbol.dispose; when refcount hits zero, a delayed detach fires
   * (retain-after-detach window) — reattach within it reuses the
   * same session with no wire cost.
   *
   * Use case: React StrictMode double-invoke, HMR-preserved state,
   * route-remount within the sweep window. Every adapter that
   * derives a session from a stable config should use this instead
   * of `mountView`.
   */
  mountViewIdempotent(key: string, req: MountRequest): Promise<ViewConnection>;
  resumeView(req: ResumeViewRequest): Promise<ViewConnection>;
  /**
   * D-008: attach to a server-rendered subtree.
   *
   * Opens a `ViewConnection` against the capsule-side instance the
   * SSR pass created (via `MountRequest.instanceName =
   * descriptor.instanceName` — D-006 second-attach path). Does NOT
   * fetch a fresh snapshot; the caller is expected to have already
   * hydrated the DOM (typically by wiring `DomPatcher.hydrate`
   * against the SSR'd subtree).
   *
   * The `root` parameter is deliberately part of the signature even
   * though `hydrate` itself doesn't touch the DOM — it establishes
   * the contract that hydration is a coupled operation (adopt the
   * DOM, then attach the transport). Adapter authors commonly want
   * both.
   */
  hydrate(
    root: HTMLElement,
    descriptor: ResumeDescriptor,
    options?: HydrateOptions,
  ): Promise<ViewConnection>;
  /**
   * D-008 + D-005: refcounted, idempotent hydrate. Same cache as
   * `mountViewIdempotent`; a second call with the same key
   * short-circuits to the already-open connection. Composition
   * verbatim per D-008 §2.
   */
  hydrateIdempotent(
    key: string,
    root: HTMLElement,
    descriptor: ResumeDescriptor,
    options?: HydrateOptions,
  ): Promise<ViewConnection>;
  shutdown(): Promise<void>;
  /**
   * §15.9 diagnostic — dump the wasm-cm TRACE ring from the first
   * live component (the counter under Phase 1). Returns raw bytes;
   * see `LiveInstance.dumpTrace()` for parsing shape. Only meaningful
   * when a component has been mounted at least once; returns an empty
   * Uint8Array otherwise.
   */
  _dumpTrace(componentIdent: string): Promise<Uint8Array>;
}

class WasmOSHandleImpl implements WasmOSHandle {
  private readonly runtimeGuestBytes: Uint8Array;
  private readonly componentFetcher: ComponentFetcher;
  // One LiveInstance per (component ident) — we cache by ident so
  // repeat mounts of the same component reuse the instance. The
  // interface-name is fixed to `wasmos:ui/reactive-view@0.1.0` for
  // Phase 1; the world only exports that one.
  private readonly instanceByComponent = new Map<string, Promise<LiveInstance>>();
  // D-005: keyed session cache with refcount + delayed teardown.
  // Same key → same Promise across concurrent + repeat callers.
  private readonly sessionByKey = new Map<
    string,
    {
      promise: Promise<ViewConnection>;
      refcount: number;
      // Pending sweep timer (delayed teardown). Cleared on reattach.
      sweepTimer: ReturnType<typeof setTimeout> | null;
    }
  >();
  // Retain-after-detach window. Matches the server-side sweeper's
  // default (~30s in wasmos-ui-runtime). During this window a
  // reattach short-circuits back to the cached session.
  private readonly RETAIN_AFTER_DETACH_MS = 30_000;
  private shutdownCalled = false;

  constructor(runtimeGuestBytes: Uint8Array, componentFetcher: ComponentFetcher) {
    this.runtimeGuestBytes = runtimeGuestBytes;
    this.componentFetcher = componentFetcher;
  }

  private ensureAlive(op: string): void {
    if (this.shutdownCalled) {
      throw new WasmOSError(`wasmos-browser: ${op} called after shutdown`);
    }
  }

  private async liveFor(componentIdent: string): Promise<LiveInstance> {
    let pending = this.instanceByComponent.get(componentIdent);
    if (pending) return pending;
    pending = (async () => {
      const componentBytes = await this.componentFetcher(componentIdent);
      const { live } = await bootAndLoad({
        runtimeGuestBytes: this.runtimeGuestBytes,
        componentBytes,
        interfaceName: INTERFACE,
      });
      return live;
    })();
    this.instanceByComponent.set(componentIdent, pending);
    return await pending;
  }

  async mountView(req: MountRequest): Promise<ViewConnection> {
    this.ensureAlive("mountView");
    const live = await this.liveFor(req.component);
    const result = await mount(live, req);
    if (result.tag === "err") {
      const err = result.val;
      throw new WasmOSError(
        `wasmos-browser: mount rejected by guest: ${err.tag}` +
          ("val" in err ? ` — ${JSON.stringify(err.val)}` : ""),
        { cause: err },
      );
    }
    // Fetch metadata to know the view-id assigned by the guest. We
    // reuse the ViewSession the generated `mount` returned for that
    // single lookup, then rewrap its handle in a ViewConnectionImpl
    // that carries the discovered view-id. The throwaway session is
    // GC'd without dispose — the handle it wraps is now owned by the
    // returned ViewConnectionImpl's own ViewSession, so there's no
    // double-drop.
    const session = result.val;
    const meta = await session.metadata();
    return new ViewConnectionImpl(live, session.__handle, meta.id);
  }

  async mountViewIdempotent(
    key: string,
    req: MountRequest,
  ): Promise<ViewConnection> {
    this.ensureAlive("mountViewIdempotent");
    let entry = this.sessionByKey.get(key);
    if (entry) {
      // Cancel any pending sweep — a reattach within the window
      // reuses the live session.
      if (entry.sweepTimer !== null) {
        clearTimeout(entry.sweepTimer);
        entry.sweepTimer = null;
      }
      entry.refcount += 1;
      return this.wrapWithRelease(await entry.promise, key);
    }
    // D-006: derive the wire-level instance-name from the D-005
    // browser-shell cache key. Same key → same logical name → same
    // capsule-side instance (once the capsule implements the
    // registry; today the browser-shell cache carries the semantics
    // for the same-tab case).
    const augmented: MountRequest = {
      ...req,
      instanceName: req.instanceName ?? key,
    };
    const rawPromise = this.mountView(augmented);
    entry = { promise: rawPromise, refcount: 1, sweepTimer: null };
    this.sessionByKey.set(key, entry);
    // If the mount fails, drop the entry so retries can succeed.
    rawPromise.catch(() => {
      if (this.sessionByKey.get(key) === entry) {
        this.sessionByKey.delete(key);
      }
    });
    return this.wrapWithRelease(await rawPromise, key);
  }

  private wrapWithRelease(
    conn: ViewConnection,
    key: string,
  ): ViewConnection {
    // Wrap detach + dispose so each release decrements the
    // refcount. The underlying connection is shared across callers;
    // only the wrapper's release hook is per-caller.
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      const entry = this.sessionByKey.get(key);
      if (!entry) return;
      entry.refcount -= 1;
      if (entry.refcount > 0) return;
      // Zero: schedule delayed detach. If a reattach happens within
      // the window, the timer gets cleared and the session stays.
      entry.sweepTimer = setTimeout(() => {
        // Only detach if refcount is still zero — a race between
        // sweep firing and a reattach that increments the count
        // then releases is possible; the sweep check gates it.
        if (this.sessionByKey.get(key) !== entry) return;
        if (entry.refcount !== 0) return;
        this.sessionByKey.delete(key);
        conn.detach().catch(() => {
          // Best-effort; session may have already been reaped
          // server-side.
        });
      }, this.RETAIN_AFTER_DETACH_MS);
    };
    // Proxy that overrides detach and Symbol.dispose to trigger
    // release exactly once. Every other method delegates.
    return new Proxy(conn, {
      get(target, prop) {
        if (prop === "detach") {
          return async () => {
            release();
            // Don't call target.detach() eagerly — the sweep does it
            // when refcount reaches zero. Idempotent release
            // semantics per D-005.
          };
        }
        if (prop === Symbol.dispose) {
          return () => release();
        }
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        return (target as any)[prop];
      },
    }) as ViewConnection;
  }

  async resumeView(req: ResumeViewRequest): Promise<ViewConnection> {
    this.ensureAlive("resumeView");
    // Route the continuation string through the same wire mount uses.
    // The wasmos:ui WIT already carries `continuation: option<string>`
    // in `mount-request`; the guest is what decides whether the
    // descriptor refers to a live instance (resume) or a fresh one
    // (invalid — reject with `invalid-continuation`).
    //
    // We deliberately go through `mountView` rather than short-
    // circuiting a cached session: the whole point of resume is that
    // the caller has a descriptor for a session the browser-shell may
    // not have seen (a different tab, a fresh page load, a
    // Continuity-migrated capsule). The guest is authoritative — if
    // the descriptor names something live, we get the same underlying
    // instance back; if not, the guest returns `invalid-continuation`
    // and `mountView` surfaces that as a `WasmOSError`.
    const mountReq: MountRequest = {
      component: req.component,
      projection: req.projection,
      parameters: req.parameters ?? [],
      continuation: req.continuation,
      instanceName: req.instanceName,
    };
    return await this.mountView(mountReq);
  }

  async hydrate(
    _root: HTMLElement,
    descriptor: ResumeDescriptor,
    options?: HydrateOptions,
  ): Promise<ViewConnection> {
    this.ensureAlive("hydrate");
    const conn = await this.openHydratedSession(descriptor);
    if (options?.verifySnapshotHash) {
      await this.verifySnapshotHash(conn, descriptor, options);
    }
    return conn;
  }

  async hydrateIdempotent(
    key: string,
    root: HTMLElement,
    descriptor: ResumeDescriptor,
    options?: HydrateOptions,
  ): Promise<ViewConnection> {
    this.ensureAlive("hydrateIdempotent");
    // Route through the same sessionByKey cache as
    // mountViewIdempotent — a page that hydrates then re-mounts under
    // the same key MUST see the same live ViewConnection. D-005 +
    // D-008 §2 compose exactly this way.
    let entry = this.sessionByKey.get(key);
    if (entry) {
      if (entry.sweepTimer !== null) {
        clearTimeout(entry.sweepTimer);
        entry.sweepTimer = null;
      }
      entry.refcount += 1;
      return this.wrapWithRelease(await entry.promise, key);
    }
    const rawPromise = this.hydrate(root, descriptor, options);
    entry = { promise: rawPromise, refcount: 1, sweepTimer: null };
    this.sessionByKey.set(key, entry);
    rawPromise.catch(() => {
      if (this.sessionByKey.get(key) === entry) {
        this.sessionByKey.delete(key);
      }
    });
    return this.wrapWithRelease(await rawPromise, key);
  }

  /**
   * Opt-in dev-mode divergence detection. Fetches a fresh snapshot
   * from the just-opened session, hashes it identically to the SSR
   * pass (canonical JSON → SHA-256 → hex), and compares against the
   * descriptor's `snapshotHash`. Deliberately costs one snapshot
   * round-trip — the very thing hydrate exists to skip — so this
   * belongs behind an opt-in flag.
   */
  private async verifySnapshotHash(
    conn: ViewConnection,
    descriptor: ResumeDescriptor,
    options: HydrateOptions,
  ): Promise<void> {
    const expected = descriptor.snapshotHash;
    if (expected === undefined) {
      const info: HydrateDivergence = { kind: "hash-missing" };
      if (options.onDivergence) {
        options.onDivergence(info);
      } else {
        // No handler: report as a console warning rather than throwing;
        // absent hash is a server-configuration signal, not a live
        // divergence.
        // eslint-disable-next-line no-console
        console.warn(
          "wasmos-sdk: hydrate verifySnapshotHash enabled but descriptor has no snapshotHash",
        );
      }
      return;
    }
    const fresh = await conn.snapshot();
    const actual = await hashSnapshot(fresh);
    if (actual === expected) return;
    const info: HydrateDivergence = {
      kind: "hash-mismatch",
      expected,
      actual,
    };
    if (options.onDivergence) {
      options.onDivergence(info);
    } else {
      throw new WasmOSError(
        `wasmos-sdk: hydrate snapshot-hash mismatch — expected ${expected}, got ${actual}`,
      );
    }
  }

  /**
   * D-008 §2 — open a ViewConnection for a pre-rendered subtree.
   *
   * The mount goes through the normal `mountView` path but with
   * `instanceName = descriptor.instanceName` so the capsule's D-006
   * (name, scope) registry resolves it to the SAME instance the SSR
   * pass created. No fresh instance is minted; the server-side
   * mount already did that work.
   *
   * We do NOT fetch a snapshot — the DOM already has one. The patch
   * stream picks up from `descriptor.view.version` (the runtime's
   * gap-detection path will `resynchronize` if the capsule has
   * advanced further; a small drift is expected).
   */
  private async openHydratedSession(
    descriptor: ResumeDescriptor,
  ): Promise<ViewConnection> {
    if (!isResumeDescriptor(descriptor)) {
      throw new WasmOSError(
        "wasmos-browser: hydrate called with a malformed ResumeDescriptor " +
          "(envelope mismatch or missing required fields)",
      );
    }
    if (descriptor.capsule.kind !== "in-page") {
      throw new WasmOSError(
        `wasmos-browser: hydrate: capsule.kind='${descriptor.capsule.kind}' ` +
          "is not supported in Phase 2 (Phase 3 will add the remote transport)",
      );
    }
    const mountReq: MountRequest = {
      component: descriptor.component,
      projection: descriptor.projection,
      parameters: descriptor.parameters.map((p) => ({
        name: p.name,
        value: p.value,
      })) as ViewParameter[],
      continuation: undefined,
      instanceName: descriptor.instanceName,
    };
    // The capsule's (name, scope) registry will return the same
    // instance the SSR pass mounted (D-006 second-attach clause).
    // The mountView path fetches metadata on its own — the returned
    // connection's viewId comes from that lookup. The pre-rendered
    // DOM is already at descriptor.view.version; the returned view's
    // version will be equal or ahead, and the patch stream picks up
    // from wherever the guest is.
    return await this.mountView(mountReq);
  }

  async _dumpTrace(componentIdent: string): Promise<Uint8Array> {
    const pending = this.instanceByComponent.get(componentIdent);
    if (!pending) return new Uint8Array(0);
    const live = await pending;
    return live.dumpTrace();
  }

  async shutdown(): Promise<void> {
    if (this.shutdownCalled) return;
    this.shutdownCalled = true;
    // Cancel any pending idempotent-mount sweep timers so a delayed
    // detach cannot fire against a torn-down boot bundle.
    for (const entry of this.sessionByKey.values()) {
      if (entry.sweepTimer !== null) {
        clearTimeout(entry.sweepTimer);
        entry.sweepTimer = null;
      }
    }
    this.sessionByKey.clear();
    // Drive each cached LiveInstance's shutdown() — which in turn
    // drives the boot bundle's `shutdown()` and the runtime-guest's
    // `wasmcm_shutdown` export. `liveFor` returns a Promise, so we
    // may have a still-pending live instance; await settlement then
    // shut down anything that made it through, and swallow rejections
    // so a failing boot doesn't wedge the teardown path.
    const pendings = Array.from(this.instanceByComponent.values());
    this.instanceByComponent.clear();
    await Promise.allSettled(
      pendings.map(async (p) => {
        try {
          const live = await p;
          live.shutdown();
        } catch {
          // Boot never completed — nothing to tear down. The pending
          // promise's rejection has already been observed by whichever
          // mountView call awaited it.
        }
      }),
    );
  }
}

let sharedPromise: Promise<WasmOSHandle> | null = null;

/** Boot a fresh runtime-guest and return a handle. */
export async function init(opts: WasmOSInitOptions = {}): Promise<WasmOSHandle> {
  const runtimeGuestBytes =
    opts.runtimeGuestBytes ??
    (await fetchRuntimeGuestBytes(opts.runtimeGuestUrl ?? DEFAULT_RUNTIME_GUEST_URL));
  const componentFetcher = opts.componentFetcher ?? defaultComponentFetcher();
  return new WasmOSHandleImpl(runtimeGuestBytes, componentFetcher);
}

/**
 * Convenience singleton — Elena adapter uses this to share ONE
 * runtime across many custom elements without each one booting its
 * own guest. First caller's options win; subsequent calls ignore
 * their options and return the same handle.
 */
export async function shared(opts: WasmOSInitOptions = {}): Promise<WasmOSHandle> {
  if (sharedPromise === null) sharedPromise = init(opts);
  return await sharedPromise;
}
