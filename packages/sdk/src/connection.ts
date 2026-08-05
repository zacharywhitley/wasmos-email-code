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
   * Client-side short-circuit cancel of an in-flight `command()`
   * keyed by its `idempotencyKey` (D-009).
   *
   * Two shapes, selected by `opts.awaitGuestCancel`:
   *
   * **Default (`awaitGuestCancel` unset or `false`) — short-circuit
   * fast path.** The observable outcome comes from the SDK; the
   * wire-level cancel is a best-effort signal a cooperating guest
   * may honour:
   *
   * 1. **Local short-circuit.** If a `command()` with matching
   *    `idempotencyKey` is currently awaiting on this connection,
   *    that awaiter's promise is resolved immediately with
   *    `CommandResult { tag: "rejected", val: { code: "cancelled",
   *    message: "cancelled by idempotency-key \"<key>\"" } }` —
   *    the same shape the runtime actor synthesises server-side.
   *    The caller sees a definite outcome without waiting on the
   *    guest.
   * 2. **Wire cancel (best-effort).** The generated client's
   *    `cancelCommand` is dispatched too; a cooperating guest gets
   *    the signal and can unwind its own `spawn_local` work. Under
   *    the pre-empt call class (D-009 follow-up, wasm-cm 66c0bdc)
   *    the wire call bypasses `LiveInstance.callChain` and reaches
   *    the guest's `cancel-command` handler even while the outer
   *    `command()` is still on the stack — but the local caller
   *    has already been resolved synthetically, so the wire result
   *    is bookkeeping. Any patches the guest keeps emitting are
   *    the acknowledged partial-cancel leak documented in D-009.
   *
   * **Strict (`awaitGuestCancel: true`) — no-leaked-patches path.**
   * D-009 follow-up: dispatch the wire `cancel-command` FIRST via
   * the pre-empt bypass (skips `LiveInstance.callChain`, so it
   * interleaves with the in-flight `command()`), AWAIT its return,
   * THEN resolve the local awaiter synthetically. By the time the
   * awaiter sees the synthetic Rejected, the guest has observed the
   * cancel and (for a cooperating guest) dropped the patch writer
   * for the target command's stream — so no further patches for
   * this command can arrive on the subscribe-patches stream. Costs
   * a round-trip's worth of latency in exchange for the stronger
   * "no post-cancel patches" contract. Non-cooperating guests fall
   * back to the fast path's semantics.
   *
   * Return value:
   *   - `true` if a local inflight caller was matched and resolved
   *     by this cancel — the D-009 short-circuit fired.
   *   - `false` if no local caller matched (the command already
   *     completed, was never issued, or the key doesn't line up),
   *     AND the wire-level cancel returned false too.
   *
   * Multi-race safety (both shapes):
   *   - Natural completion arriving BEFORE the short-circuit fires
   *     wins: the caller sees the guest's real result and cancel
   *     becomes a no-op.
   *   - Short-circuit arriving BEFORE natural completion wins: the
   *     guest's real result is dropped silently (logged at debug).
   *   - Delete-before-resolve keeps the two races from double-
   *     resolving the same awaiter (see D-009 §"Multi-race safety").
   *
   * Semantics mirror `AbortController` for `fetch()` — the caller
   * always sees a definite outcome regardless of guest cooperation.
   */
  cancel(idempotencyKey: string, opts?: CancelOptions): Promise<boolean>;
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

/**
 * Options for {@link ViewConnection#cancel}. See the method doc for
 * the semantic differences between the default fast path and
 * `awaitGuestCancel: true`.
 */
export interface CancelOptions {
  /**
   * Wait for the guest's `cancel-command` handler to return before
   * resolving the awaiter. Trades a round-trip's latency for the
   * D-009 follow-up's "no leaked patches" contract: a cooperating
   * guest will have dropped the target command's patch writer by
   * the time this resolves, so no further patches for the cancelled
   * command can arrive.
   *
   * Default `false` — the original D-009 short-circuit behaviour,
   * fastest but leaks patches that were in-flight in the guest.
   */
  awaitGuestCancel?: boolean;
}

/** One awaiter of an inflight command() promise. */
interface InflightEntry {
  resolve: (r: CommandResult) => void;
  reject: (err: unknown) => void;
}

export class ViewConnectionImpl implements ViewConnection {
  readonly viewId: string;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  private readonly session: any; // generated ViewSession — untyped .mjs
  private disposed = false;
  private detached = false;
  // D-009: track every in-flight command() by its idempotency-key so
  // cancel() can short-circuit the awaiter without waiting on the
  // guest. A Map<string, Set<Entry>> because duplicate-key callers
  // (SDK does not enforce uniqueness — the runtime dedups on the
  // wire) each need their own resolver tracked; cancel(key) fans a
  // synthetic Rejected("cancelled") across the whole set. Empty
  // idempotency-keys are still tracked under "" — cancel("") is a
  // legal (if awkward) way to cancel every keyless command.
  //
  // We deliberately do NOT touch LiveInstance.callChain here — the
  // wasm callExport for the in-flight command is already in-progress
  // inside wasm-cm and cannot be aborted from the JS side. The
  // short-circuit resolves the caller's outer promise; the underlying
  // callChain slot advances naturally when the guest returns; any
  // patches the guest emits on its own continuation land as normal
  // patches after the cancel (this is the acknowledged partial-cancel
  // leak in D-009).
  private readonly inflight = new Map<string, Set<InflightEntry>>();
  // Synthetic-key counter for callers that don't supply an
  // idempotencyKey. Rare (D-005 encourages callers to supply one),
  // but the SDK shouldn't silently fail to track them. Keys shaped
  // "sdk-synthetic-<n>" so cancel() from the app can't accidentally
  // collide with them.
  private syntheticKeyCounter = 0;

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
    // Choose a tracking key. Prefer the caller's idempotency-key so
    // cancel() finds this exact entry; fall back to a synthetic id
    // that cancel() cannot reach (deliberate — the caller has no
    // handle to it anyway, so it exists only for cleanup bookkeeping).
    const key =
      typeof cmd.idempotencyKey === "string" && cmd.idempotencyKey.length > 0
        ? cmd.idempotencyKey
        : `sdk-synthetic-${++this.syntheticKeyCounter}`;
    return await new Promise<CommandResult>((resolve, reject) => {
      const entry: InflightEntry = { resolve, reject };
      let entries = this.inflight.get(key);
      if (!entries) {
        entries = new Set();
        this.inflight.set(key, entries);
      }
      entries.add(entry);
      // Fire the wire call. We deliberately don't await here — the
      // outer promise is our contract with the caller; either the
      // natural result or the synthetic cancel resolves it, whichever
      // fires first.
      this.session.command(cmd).then(
        (natural: CommandResult) => {
          if (this.consumeInflight(key, entry)) {
            resolve(natural);
          } else {
            // Cancel already resolved this awaiter with a synthetic
            // Rejected("cancelled"). Drop the natural result silently
            // — logging at debug so a curious operator can still see
            // the guest actually completed.
            try {
              // eslint-disable-next-line no-console
              console.debug(
                "wasmos-sdk: dropping natural command result after cancel short-circuit",
                { key, natural },
              );
            } catch {
              // console.debug isn't guaranteed everywhere; failure
              // here is not a correctness issue.
            }
          }
        },
        (err: unknown) => {
          if (this.consumeInflight(key, entry)) {
            reject(err);
          } else {
            // Same shape as the success arm — cancel already resolved
            // the awaiter; swallow the guest's error so we don't
            // surface an unhandled rejection.
            try {
              // eslint-disable-next-line no-console
              console.debug(
                "wasmos-sdk: dropping command error after cancel short-circuit",
                { key, err },
              );
            } catch {
              // See note in success arm.
            }
          }
        },
      );
    });
  }

  /**
   * Try to remove `entry` from the inflight map. Returns true if this
   * call was the one that removed it (the natural-completion path
   * should resolve/reject the caller); false if some other path
   * (cancel short-circuit) already claimed it.
   */
  private consumeInflight(key: string, entry: InflightEntry): boolean {
    const entries = this.inflight.get(key);
    if (!entries || !entries.has(entry)) return false;
    entries.delete(entry);
    if (entries.size === 0) this.inflight.delete(key);
    return true;
  }

  async cancel(
    idempotencyKey: string,
    opts?: CancelOptions,
  ): Promise<boolean> {
    this.ensureAlive("cancel");
    const awaitGuestCancel = opts?.awaitGuestCancel === true;
    const entries = this.inflight.get(idempotencyKey);
    const localMatched = entries !== undefined && entries.size > 0;

    // Snapshot the synthetic Rejected once — both paths use the same
    // shape, and mirror of the runtime actor's Cancel arm
    // (crates/wasmos-ui-runtime/src/session.rs::run_session_actor).
    const synthetic: CommandResult = {
      tag: "rejected",
      val: {
        code: "cancelled",
        message: `cancelled by idempotency-key ${JSON.stringify(idempotencyKey)}`,
      },
    };

    // Wire dispatch factory: `cancelCommand` is a cancel-* prefixed
    // method, so the generated client routes it through
    // LiveInstance.callMethod which classifies it as
    // PreemptClass.preempt — the call bypasses the callChain queue
    // and reaches wasm-cm's dispatch even while the outer command()
    // is still on the stack. See instantiate.ts's classifyExport for
    // the SDK-side mirror of wasm-cm 66c0bdc's classifier.
    const dispatchWire = (): Promise<boolean> =>
      (this.session.cancelCommand(idempotencyKey) as Promise<boolean>).catch(
        (err: unknown) => {
          try {
            // eslint-disable-next-line no-console
            console.debug("wasmos-sdk: wire cancelCommand errored", {
              idempotencyKey,
              err,
            });
          } catch {
            // See consumeInflight's success arm.
          }
          return false;
        },
      );

    if (awaitGuestCancel) {
      // D-009 follow-up strict path — dispatch the wire cancel
      // FIRST (via the preempt bypass), await its return, THEN
      // resolve the local awaiter synthetically. By the time we
      // resolve, the runtime actor's Cancel arm has dropped the
      // target command's patch writer, so no further patches for
      // this command reach the caller.
      //
      // Delete-before-resolve still holds: we remove the inflight
      // entries just before resolving them, so a natural
      // completion arriving during our await for the wire cancel
      // sees an empty map and drops its result silently. (Under
      // strict, the natural completion also can't actually complete
      // because a cooperating guest stops before writing more —
      // but the race safety costs nothing extra so we keep it.)
      const guestObserved = await dispatchWire();
      // Re-check inflight state — the guest may have completed
      // naturally between our dispatch and its return (fast guest
      // that finished before observing the flag), in which case
      // the natural resolver already claimed the awaiter.
      const currentEntries = this.inflight.get(idempotencyKey);
      const stillMatched =
        currentEntries !== undefined && currentEntries.size > 0;
      if (stillMatched) {
        this.inflight.delete(idempotencyKey);
        for (const entry of currentEntries!) {
          entry.resolve(synthetic);
        }
        return true;
      }
      // Local awaiter already resolved by natural completion (or
      // never existed) — fall back to the wire result the caller
      // asked us to observe.
      return localMatched || guestObserved;
    }

    // Fast path — the original D-009 short-circuit. Local synthetic
    // resolve fires immediately; wire cancel is fire-and-forget
    // through the preempt bypass so it interleaves with the outer
    // command's execution and reaches the guest as soon as the
    // wasm-cm scheduler picks it up.
    if (localMatched) {
      // Delete FIRST so the natural-completion race sees an empty
      // map and drops its arriving result silently.
      this.inflight.delete(idempotencyKey);
      for (const entry of entries!) {
        entry.resolve(synthetic);
      }
    }
    const wirePromise = dispatchWire();
    if (localMatched) {
      // Log the eventual guest response for diagnostics; a debug
      // consumer can correlate.
      void wirePromise.then((guestObserved: boolean) => {
        try {
          // eslint-disable-next-line no-console
          console.debug(
            "wasmos-sdk: wire cancelCommand settled after local short-circuit",
            { idempotencyKey, guestObserved },
          );
        } catch {
          // See consumeInflight's success arm.
        }
      });
      return true;
    }
    // No local match. Fall back to the wire's answer — cancel() may
    // be reaching a command dispatched through some other path
    // (raw generated client, another SDK instance sharing the same
    // session handle). Whatever the guest says goes.
    return await wirePromise;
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
