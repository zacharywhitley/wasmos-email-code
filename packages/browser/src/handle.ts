// One booted runtime-guest + its mounted view sessions.

import type { MountRequest } from "@wasmos/protocol";

import { decodeFrame, encodeFrame } from "./codec.js";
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
import { decodeMountReturn, encodeMountRequest } from "./schema.js";

const INTERFACE = "wasmos:ui/reactive-view@0.1.0";

export interface WasmOSInitOptions {
  runtimeGuestUrl?: string;
  runtimeGuestBytes?: Uint8Array;
  componentFetcher?: ComponentFetcher;
}

export interface ResumeViewRequest {
  continuation: string;
}

export interface WasmOSHandle {
  mountView(req: MountRequest): Promise<ViewConnection>;
  resumeView(req: ResumeViewRequest): Promise<ViewConnection>;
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
    const args = encodeFrame([encodeMountRequest(req)]);
    const raw = await live.callTopLevel("mount", args);
    const values = decodeFrame(raw);
    if (values.length !== 1) {
      throw new WasmOSError(
        `wasmos-browser: mount expected 1 return value, got ${values.length}`,
      );
    }
    const result = decodeMountReturn(values[0]!);
    if (!result.ok) {
      throw new WasmOSError(
        `wasmos-browser: mount rejected by guest: ${result.error.tag}` +
          ("val" in result.error ? ` — ${JSON.stringify(result.error.val)}` : ""),
        { cause: result.error },
      );
    }
    // Fetch metadata to know the view-id assigned by the guest.
    const conn = new ViewConnectionImpl(live, result.handle, "");
    const meta = await conn.metadata();
    return new ViewConnectionImpl(live, result.handle, meta.id);
  }

  async resumeView(_req: ResumeViewRequest): Promise<ViewConnection> {
    this.ensureAlive("resumeView");
    throw new WasmOSError(
      "wasmos-browser: resumeView is not implemented in Phase 1 (see PLAN.md §13 / Phase 4)",
    );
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
    // TODO(phase1-followup): the runtime-guest driver has no
    // explicit teardown/free API on the JS side today. Dropping our
    // references and letting the WebAssembly.Instance GC is the best
    // we can do; downstream a graceful `wasmcm_shutdown` export would
    // let us bill the guest for a clean shutdown pass.
    this.instanceByComponent.clear();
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
