// Capsule transport — how @wasmos/sdk reaches a capsule.
//
// PLAN.md §14.1: the roadmap toward D-006's cross-tab clause is to
// move the capsule out of the browser tab (SharedWorker, service
// worker, or a full Continuity-backed capsule host). At the SDK
// level the shape of that shift is "the wire behind
// {@link WasmOSHandle} becomes swappable" — an interface that a
// caller of `mountView` cannot see through.
//
// This module ships the interface (`CapsuleTransport`) and the
// today-only implementation (`InPageTransport`, the boot-and-mount
// flow that used to live inline in `handle.ts`). Follow-up commits
// plug in `SharedWorkerTransport` behind the same interface, at
// which point the two are indistinguishable from a
// {@link ViewConnection} caller's perspective.
//
// The abstraction deliberately keeps the browser-shell concerns
// (D-005's `sessionByKey` refcounted-idempotent cache) on
// `WasmOSHandleImpl` and pushes only the wire concerns onto the
// transport — that split matches D-005 vs D-006 in
// docs/decisions.md: D-005 owns "when do we send a mount request,"
// D-006 owns "what does the capsule do with the identity we send,"
// and the transport is the wire between them.

import type { MountRequest, ViewError } from "@wasmos/protocol";
// eslint-disable-next-line @typescript-eslint/ban-ts-comment
// @ts-ignore — generated .mjs; typed via .d.mts sibling
import { mount } from "@wasmos/protocol/client";

import type { ViewConnection } from "./connection.js";
import { ViewConnectionImpl } from "./connection.js";
import { WasmOSError } from "./errors.js";
import type { ComponentFetcher, LiveInstance } from "./instantiate.js";
import { bootAndLoad } from "./instantiate.js";

/**
 * The wire between {@link WasmOSHandle} and a capsule.
 *
 * Two implementations ship / are planned:
 *
 * - {@link InPageTransport} — today's behaviour: boot a
 *   runtime-guest in the caller's own tab, mount view sessions
 *   against it. Same-tab, same-thread, JSPI-preferred with sync
 *   fallback.
 *
 * - `SharedWorkerTransport` (PLAN.md §14.1 follow-up) — the
 *   runtime-guest lives inside a `SharedWorker`, one instance per
 *   `(origin, componentIdent)` shared across every tab on the
 *   origin. Commands and patch streams cross a `MessagePort`.
 *   Closes D-006's cross-tab clause structurally: the capsule
 *   really is a single instance, not two tab-local capsules kept
 *   in lockstep by a demo-only relay.
 *
 * The interface is deliberately narrow — `mountView` /
 * `mountViewIdempotent` / `hydrate` / `resumeView` on
 * {@link WasmOSHandle} all reduce to `openSession(req)` at the
 * wire level. The D-005 keyed-idempotent cache stays on
 * `WasmOSHandleImpl` because it's a browser-shell concern and
 * survives the transport swap.
 */
export interface CapsuleTransport {
  /**
   * Mount a fresh view session against the capsule for
   * `req.component`. The transport is responsible for locating (or
   * booting) the capsule-side instance and routing the wire-level
   * mount through it. Returns a {@link ViewConnection} whose calls
   * (`command`, `snapshot`, `subscribePatches`, ...) travel through
   * the transport transparently.
   *
   * On rejection the transport surfaces the guest's
   * {@link ViewError} wrapped in a {@link WasmOSError}, matching
   * the shape callers of `mountView` see today.
   */
  openSession(req: MountRequest): Promise<ViewConnection>;

  /**
   * D-006 diagnostic: list every logical instance-name the
   * capsule for `componentIdent` currently has registered under
   * the caller's security scope. Anonymous instances (mounted
   * without an explicit `instanceName`) appear with their
   * auto-generated `anon-N` names so operators can see the total
   * live-instance count.
   *
   * Returns an empty array when the transport has never opened a
   * session for this component (nothing to query).
   *
   * Backs `@wasmos/sdk/dev`'s `instances()`.
   */
  listInstances(componentIdent: string): Promise<string[]>;

  /**
   * §15.9 diagnostic: dump wasm-cm's TRACE ring from the capsule
   * instance for `componentIdent`. Returns raw bytes; see
   * `LiveInstance.dumpTrace()` for parsing shape. Returns an empty
   * `Uint8Array` when the transport has never booted the component
   * (nothing to dump).
   */
  dumpTrace(componentIdent: string): Promise<Uint8Array>;

  /**
   * Best-effort graceful teardown. Drives every live capsule
   * instance owned by the transport to its shutdown path, releases
   * wire resources (worker ports, boot bundles), and poisons the
   * transport so post-shutdown calls throw. Idempotent.
   */
  shutdown(): Promise<void>;
}

/** Options for {@link InPageTransport}. */
export interface InPageTransportOptions {
  /** Runtime-guest wasm bytes — the wasm-cm loader module. */
  runtimeGuestBytes: Uint8Array;
  /** Fetcher for component wasms, keyed by the ident on `MountRequest.component`. */
  componentFetcher: ComponentFetcher;
}

/**
 * The Phase-1 transport: boot a runtime-guest inside the caller's
 * own tab, cache one {@link LiveInstance} per `componentIdent`,
 * mount view sessions against it in-page.
 *
 * This is the code that used to live inline in `WasmOSHandleImpl` —
 * extracted so the `SharedWorkerTransport` follow-up can plug in
 * under the same {@link CapsuleTransport} interface without touching
 * `WasmOSHandle`'s public surface. Behaviour is unchanged.
 */
export class InPageTransport implements CapsuleTransport {
  private static readonly INTERFACE = "wasmos:ui/reactive-view@0.1.0";

  private readonly runtimeGuestBytes: Uint8Array;
  private readonly componentFetcher: ComponentFetcher;
  // One LiveInstance per (component ident) — cached by ident so
  // repeat mounts of the same component reuse the instance. The
  // interface-name is fixed to `wasmos:ui/reactive-view@0.1.0` for
  // Phase 1; the world only exports that one.
  private readonly instanceByComponent = new Map<
    string,
    Promise<LiveInstance>
  >();
  private shutdownCalled = false;

  constructor(opts: InPageTransportOptions) {
    this.runtimeGuestBytes = opts.runtimeGuestBytes;
    this.componentFetcher = opts.componentFetcher;
  }

  private ensureAlive(op: string): void {
    if (this.shutdownCalled) {
      throw new WasmOSError(
        `wasmos-browser: ${op} called after transport shutdown`,
      );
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
        interfaceName: InPageTransport.INTERFACE,
      });
      return live;
    })();
    this.instanceByComponent.set(componentIdent, pending);
    // If boot fails, drop the cached rejection so retries can
    // succeed — matches the D-005 mount-failure recovery shape.
    pending.catch(() => {
      if (this.instanceByComponent.get(componentIdent) === pending) {
        this.instanceByComponent.delete(componentIdent);
      }
    });
    return await pending;
  }

  async openSession(req: MountRequest): Promise<ViewConnection> {
    this.ensureAlive("openSession");
    const live = await this.liveFor(req.component);
    const result = (await mount(live, req)) as
      | { tag: "ok"; val: { __handle: number; metadata: () => Promise<{ id: string }> } }
      | { tag: "err"; val: ViewError };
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
    // GC'd without dispose — the handle it wraps is now owned by
    // the returned ViewConnectionImpl's own ViewSession, so there's
    // no double-drop.
    const session = result.val;
    const meta = await session.metadata();
    return new ViewConnectionImpl(live, session.__handle, meta.id);
  }

  async listInstances(componentIdent: string): Promise<string[]> {
    this.ensureAlive("listInstances");
    const pending = this.instanceByComponent.get(componentIdent);
    if (!pending) return [];
    const live = await pending;
    const { encodeFrame, decodeFrame } = await import("@wasmos/codec");
    const raw = await live.callTopLevel("list-instances", encodeFrame([]));
    const values = decodeFrame(raw);
    if (values.length !== 1 || values[0]?.tag !== "list") {
      throw new WasmOSError(
        `wasmos-browser: list-instances expected [list], got ${JSON.stringify(values)}`,
      );
    }
    return values[0].items.map((v) => {
      if (v.tag !== "string") {
        throw new WasmOSError(
          `wasmos-browser: list-instances expected string items, got ${v.tag}`,
        );
      }
      return v.val;
    });
  }

  async dumpTrace(componentIdent: string): Promise<Uint8Array> {
    // Diagnostic; do not gate on shutdown — a caller inspecting a
    // torn-down bundle should just see the empty result.
    const pending = this.instanceByComponent.get(componentIdent);
    if (!pending) return new Uint8Array(0);
    const live = await pending;
    return live.dumpTrace();
  }

  async shutdown(): Promise<void> {
    if (this.shutdownCalled) return;
    this.shutdownCalled = true;
    // Drive each cached LiveInstance's shutdown() — which in turn
    // drives the boot bundle's `shutdown()` and the runtime-guest's
    // `wasmcm_shutdown` export. `liveFor` returns a Promise, so we
    // may have a still-pending live instance; await settlement,
    // then shut down anything that made it through, and swallow
    // rejections so a failing boot doesn't wedge the teardown
    // path.
    const pendings = Array.from(this.instanceByComponent.values());
    this.instanceByComponent.clear();
    await Promise.allSettled(
      pendings.map(async (p) => {
        try {
          const live = await p;
          live.shutdown();
        } catch {
          // Boot never completed — nothing to tear down. The
          // pending promise's rejection has already been observed
          // by whichever openSession call awaited it.
        }
      }),
    );
  }
}
