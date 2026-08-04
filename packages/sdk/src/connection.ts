// A live view session, addressable from browser JS.
//
// Wraps a guest-side `own<view-session>` handle, encoding args and
// decoding results for each of the WIT resource's methods.

import type {
  CommandResult,
  PatchSet,
  UiCommand,
  Version,
  ViewMetadata,
  ViewSnapshot,
} from "@wasmos/protocol";

import { decodeFrame, encodeFrame } from "./codec.js";
import { WasmOSError } from "./errors.js";
import type { LiveInstance } from "./instantiate.js";
import {
  borrowSession,
  decodeCommandResult,
  decodePatchSet,
  decodeViewMetadata,
  decodeViewSnapshot,
  encodeUiCommand,
} from "./schema.js";

const INTERFACE = "wasmos:ui/reactive-view@0.1.0";
const RESOURCE = "view-session";

/** Interface (public) — mirrors browser-mechanics fork §6.3. */
export interface ViewConnection {
  readonly viewId: string;
  metadata(): Promise<ViewMetadata>;
  snapshot(): Promise<ViewSnapshot>;
  command(cmd: UiCommand): Promise<CommandResult>;
  resynchronize(since: Version): Promise<ViewSnapshot>;
  detach(): Promise<void>;
  subscribePatches(): AsyncIterable<PatchSet>;
  [Symbol.dispose](): void;
}

export class ViewConnectionImpl implements ViewConnection {
  readonly viewId: string;
  private readonly handle: number;
  private readonly live: LiveInstance;
  private disposed = false;
  private detached = false;

  constructor(live: LiveInstance, handle: number, viewId: string) {
    this.live = live;
    this.handle = handle;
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
    const args = encodeFrame([borrowSession(this.handle)]);
    const out = await this.live.callMethod(RESOURCE, "metadata", args);
    const values = decodeFrame(out);
    if (values.length !== 1) {
      throw new WasmOSError(
        `wasmos-browser: metadata expected 1 return value, got ${values.length}`,
      );
    }
    return decodeViewMetadata(values[0]!);
  }

  async snapshot(): Promise<ViewSnapshot> {
    this.ensureAlive("snapshot");
    const args = encodeFrame([borrowSession(this.handle)]);
    const out = await this.live.callMethod(RESOURCE, "snapshot", args);
    const values = decodeFrame(out);
    if (values.length !== 1) {
      throw new WasmOSError(
        `wasmos-browser: snapshot expected 1 return value, got ${values.length}`,
      );
    }
    return decodeViewSnapshot(values[0]!);
  }

  async command(cmd: UiCommand): Promise<CommandResult> {
    this.ensureAlive("command");
    const args = encodeFrame([borrowSession(this.handle), encodeUiCommand(cmd)]);
    const out = await this.live.callMethod(RESOURCE, "command", args);
    const values = decodeFrame(out);
    if (values.length !== 1) {
      throw new WasmOSError(
        `wasmos-browser: command expected 1 return value, got ${values.length}`,
      );
    }
    return decodeCommandResult(values[0]!);
  }

  async resynchronize(since: Version): Promise<ViewSnapshot> {
    this.ensureAlive("resynchronize");
    const args = encodeFrame([
      borrowSession(this.handle),
      { tag: "u64", val: since },
    ]);
    const out = await this.live.callMethod(RESOURCE, "resynchronize", args);
    const values = decodeFrame(out);
    if (values.length !== 1) {
      throw new WasmOSError(
        `wasmos-browser: resynchronize expected 1 return value, got ${values.length}`,
      );
    }
    return decodeViewSnapshot(values[0]!);
  }

  async detach(): Promise<void> {
    this.ensureAlive("detach");
    if (this.detached) return;
    const args = encodeFrame([borrowSession(this.handle)]);
    await this.live.callMethod(RESOURCE, "detach", args);
    this.detached = true;
  }

  /**
   * Stream of patch-sets from the guest.
   *
   * TODO(phase2): returns an empty AsyncIterable. Wiring the real
   * wire stream requires, in order:
   *
   * 1. Add TAG_STREAM/TAG_FUTURE arms to the wasm-cm value-frame
   *    codec at `wasmcm-runtime-guest/src/codec.rs` (currently tops
   *    out at TAG_BORROW=22), extending ComponentValue with
   *    Stream(handle) / Future(handle) variants, plus matching
   *    encode/decode.
   * 2. Mirror TAG_STREAM/TAG_FUTURE in the browser-side codec at
   *    `packages/sdk/src/codec.ts`.
   * 3. Expose a runtime-guest stream-read canon op that the browser
   *    driver can drive from JS — pulling PatchSet-typed frames off
   *    the guest's writer handle and delivering them into the
   *    AsyncIterator returned here.
   *
   * The counter example bridges by re-snapshotting after each
   * `command`; @wasmos/elena's WasmOSView mixin will pick up patches
   * automatically once this iterator produces them.
   */
  subscribePatches(): AsyncIterable<PatchSet> {
    const live = this.live;
    const ensureAlive = (): void => this.ensureAlive("subscribePatches");
    ensureAlive();

    // Path B (per D-003): call the WIT method once to obtain the
    // stream handle; then drive `wasmcm_stream_read` /
    // `wasmcm_stream_is_closed` from JS via the runtime-guest
    // primitives. Poll interval doubles on empty reads up to a
    // ceiling; wakes on any observable command by the caller are
    // deferred (a real edge signal from the runtime is a Path A
    // follow-up).
    const args = encodeFrame([borrowSession(this.handle)]);
    const handlePromise = live
      .callMethod(RESOURCE, "subscribe-patches", args)
      .then((out) => {
        const values = decodeFrame(out);
        if (values.length !== 1 || values[0]?.tag !== "stream") {
          throw new WasmOSError(
            `subscribe-patches: expected [stream], got ${JSON.stringify(values)}`,
          );
        }
        return values[0].handle;
      });

    async function* iter(): AsyncGenerator<PatchSet> {
      const streamHandle = await handlePromise;
      let delay = 4;
      const MAX_DELAY = 128;
      const buffered: PatchSet[] = [];
      // eslint-disable-next-line no-constant-condition
      while (true) {
        ensureAlive();
        // Flush anything we've already buffered before polling
        // again — keeps the iterator responsive across bursts.
        while (buffered.length > 0) {
          yield buffered.shift()!;
        }
        const frame = live.streamRead(streamHandle, 16);
        if (frame.length > 0) {
          const values = decodeFrame(frame);
          for (const v of values) buffered.push(decodePatchSet(v));
          if (buffered.length > 0) {
            delay = 4;
            continue;
          }
        }
        if (live.streamIsClosed(streamHandle)) return;
        await new Promise((r) => setTimeout(r, delay));
        delay = Math.min(delay * 2, MAX_DELAY);
      }
    }

    return { [Symbol.asyncIterator]: () => iter() };
  }

  [Symbol.dispose](): void {
    if (this.disposed) return;
    this.disposed = true;
    // Fire-and-forget drop — we can't await inside a sync dispose.
    // Any error is logged; callers wanting deterministic cleanup use
    // `detach()` + let the runtime sweeper drop later.
    this.live
      .dropResource(RESOURCE, this.handle)
      .catch((err) =>
        // eslint-disable-next-line no-console
        console.warn(
          `wasmos-browser: ViewConnection dispose failed for view-id=${this.viewId}:`,
          err,
        ),
      );
  }
}
