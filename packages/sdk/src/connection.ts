// A live view session, addressable from browser JS.
//
// Thin wrapper around the WIT-generated `ViewSession` typed client
// (from `@wasmos/protocol/client`). The wrapper preserves the
// historical `ViewConnection` public surface — a `viewId` property
// fetched eagerly at construction time, plus `[Symbol.dispose]` —
// while all the wire marshalling lives in the generated code. See
// docs/decisions.md#d-003 for the typed-client story; the codec
// extraction to `@wasmos/codec` (task #49) broke the sdk↔protocol
// cycle that had previously blocked this swap.

import type {
  CommandResult,
  PatchSet,
  UiCommand,
  Version,
  ViewMetadata,
  ViewSnapshot,
} from "@wasmos/protocol";
// eslint-disable-next-line @typescript-eslint/ban-ts-comment
// @ts-ignore — generated .mjs; typed via .d.mts sibling
import { ViewSession } from "@wasmos/protocol/client";

import { WasmOSError } from "./errors.js";
import type { LiveInstance } from "./instantiate.js";

/** Interface (public) — mirrors browser-mechanics fork §6.3. */
export interface ViewConnection {
  readonly viewId: string;
  metadata(): Promise<ViewMetadata>;
  snapshot(): Promise<ViewSnapshot>;
  command(cmd: UiCommand): Promise<CommandResult>;
  /**
   * Best-effort cancellation of an in-flight `command()` call keyed
   * by its `idempotencyKey`. Returns `true` if the guest observed
   * the flag and unwound; `false` if the key is unknown (already
   * completed, never dispatched, or guest doesn't implement
   * cancellation). Idempotency-key reuse matches the semantics of
   * `command()` dedup: canceling an unknown key is a legal no-op,
   * not an error.
   *
   * Note that even when the guest cannot honour the cancel (returns
   * false, or is not on a yield point), the SDK / runtime resolves
   * the awaiting `command()` future with a `Rejected` result whose
   * `code` is `"cancelled"` — callers get a definite outcome
   * regardless of guest cooperation. Semantics mirror
   * `AbortController` for `fetch()`.
   */
  cancel(idempotencyKey: string): Promise<boolean>;
  resynchronize(since: Version): Promise<ViewSnapshot>;
  detach(): Promise<void>;
  /**
   * Stream of patch-sets from the guest.
   *
   * Path B (per D-003) is landed end-to-end: wasm-cm's value-frame
   * codec has TAG_STREAM/TAG_FUTURE arms and a memfull walker in
   * `stream.write`; the runtime-guest exposes `wasmcm_stream_read`
   * and `wasmcm_stream_is_closed` primitives that the generated
   * client's poll loop wraps. This method delegates to the
   * generated ViewSession's `subscribePatches`.
   *
   * Framework adapters shouldn't consume this directly —
   * @wasmos/sdk's `Projection<T>` (D-004) is the shared abstraction
   * that owns the stream-to-state transform, and @wasmos/elena's
   * `startPump` folds this stream + a `DomPatcher` onto that
   * projection. React / Vue / Svelte / Elena adapters all go
   * through those layers.
   */
  subscribePatches(): AsyncIterable<PatchSet>;
  [Symbol.dispose](): void;
}

export class ViewConnectionImpl implements ViewConnection {
  readonly viewId: string;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  private readonly session: any; // generated ViewSession — untyped .mjs
  private disposed = false;
  private detached = false;

  constructor(live: LiveInstance, handle: number, viewId: string) {
    this.session = new ViewSession(live, handle);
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
    return await this.session.metadata();
  }

  async snapshot(): Promise<ViewSnapshot> {
    this.ensureAlive("snapshot");
    return await this.session.snapshot();
  }

  async command(cmd: UiCommand): Promise<CommandResult> {
    this.ensureAlive("command");
    return await this.session.command(cmd);
  }

  async cancel(idempotencyKey: string): Promise<boolean> {
    this.ensureAlive("cancel");
    return await this.session.cancelCommand(idempotencyKey);
  }

  async resynchronize(since: Version): Promise<ViewSnapshot> {
    this.ensureAlive("resynchronize");
    return await this.session.resynchronize(since);
  }

  async detach(): Promise<void> {
    this.ensureAlive("detach");
    if (this.detached) return;
    await this.session.detach();
    this.detached = true;
  }

  subscribePatches(): AsyncIterable<PatchSet> {
    this.ensureAlive("subscribePatches");
    return this.session.subscribePatches();
  }

  [Symbol.dispose](): void {
    if (this.disposed) return;
    this.disposed = true;
    // Fire-and-forget drop through the generated client's own
    // Symbol.dispose (which routes through LiveInstance.dropResource
    // and swallows errors) so we don't hold up sync callers.
    this.session[Symbol.dispose]();
  }
}
