// @vela/rich-text — document-persistence adapter.
//
// `bindToDocument(editor, doc, options?)` wires a `VelaEditor` to a
// `@wasmos/rich-text-doc` `Document` handle:
//
//   1. Initial load — `doc.load()` bytes are parsed as JSON and
//      `editor.deserialize()`d into the editor. If the document is
//      empty (freshly created), the editor keeps whatever seed state
//      it constructed with.
//   2. Editor changes — every accepted `stateCell` update triggers a
//      debounced write. Debounce coalesces bursts (per keystroke)
//      into a single `applyPatch` call. Default 500 ms; tunable via
//      `options.debounceMs`. Design rationale: plan-doc §"Design
//      calls to make at landing time" — "Where the auto-save debounce
//      lives (editor package? doc-adapter? consumer?). Recommended:
//      doc-adapter, configurable via `bindToDocument(editor, doc,
//      { debounceMs: 500 })`."
//   3. Incoming patches — `doc.subscribe()` streams accepted patches
//      from every peer edit. Each patch is parsed as JSON + merged
//      into the editor via `deserialize()`. Phase A is last-writer-
//      wins per plan-doc §"Cross-tab sync"; a Phase B CRDT-backed
//      provider swaps the merge for a CRDT-shaped update without
//      changing this adapter's surface.
//
// The adapter tracks `expected_version` for optimistic concurrency:
// after every successful `applyPatch`, we update the tracked version
// to the returned value. On the next write, we send that value as
// `expected_version`. A conflict (returned as
// `DocumentConflictError`) triggers a reload: we re-fetch the
// current state + version and re-attempt the write once. Repeated
// conflicts drop through to the `onError` hook — the caller decides
// whether to keep retrying or surface a "someone else changed this"
// dialog.
//
// `dispose()` cancels the pending debounce, closes the subscription,
// unsubscribes from the state cell, and returns.

import type { SerializedEditorState } from "lexical";
import type { Document, Subscription } from "@wasmos/rich-text-doc";
import type { VelaEditor } from "./editor.js";
import { stringifyEditorState } from "./serialization.js";

/** Options for `bindToDocument`. Every field is optional. */
export interface BindToDocumentOptions {
  /**
   * Milliseconds to wait between the last editor change and the
   * auto-save write. Defaults to 500 ms. Lower = more writes; higher
   * = staler backing store. A value of `0` disables debounce (every
   * change writes immediately — useful for testing).
   */
  debounceMs?: number;
  /**
   * Called with the new version after every accepted write. Wire
   * this to your dirty-flag / "saved N seconds ago" chrome.
   */
  onWrite?: (version: bigint, state: SerializedEditorState) => void;
  /**
   * Called for every incoming patch merged into the editor from a
   * peer. Wire this to your presence indicator / "N unread updates
   * from Bob" chrome.
   */
  onIncoming?: (state: SerializedEditorState) => void;
  /**
   * Called on any terminal error — write failure that persists
   * across a retry, subscribe stream disconnect, parse failure on
   * an incoming patch. The adapter does NOT auto-tear-down on
   * error; the caller inspects and decides whether to `dispose()`
   * or keep going.
   */
  onError?: (err: unknown) => void;
  /**
   * Skip the initial `doc.load()` step. Use this when the caller
   * has already deserialized a seed state and wants the adapter to
   * pick up incoming patches + write from wherever the editor is
   * now. Defaults to `false`.
   */
  skipInitialLoad?: boolean;
}

/** Handle returned by `bindToDocument`. */
export interface BindingHandle {
  /** The current tracked version. Bumps on every accepted write /
   * incoming patch / initial load. `null` until the first load
   * completes; useful for a "not yet synced" indicator. */
  readonly version: () => bigint | null;
  /** Flush any pending debounced write immediately. Returns a
   * promise that resolves when the write completes (or throws on
   * failure). */
  flush(): Promise<void>;
  /** Tear down every listener + timer + subscription. Idempotent. */
  dispose(): void;
}

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8");

/**
 * Bind `editor` to `doc`. Returns a `BindingHandle`.
 */
export function bindToDocument(
  editor: VelaEditor,
  doc: Document,
  options: BindToDocumentOptions = {},
): BindingHandle {
  const debounceMs = options.debounceMs ?? 500;
  const onWrite = options.onWrite;
  const onIncoming = options.onIncoming;
  const onError = options.onError ?? ((err: unknown) => console.error(err));

  let disposed = false;
  let trackedVersion: bigint | null = null;
  let pendingTimer: ReturnType<typeof setTimeout> | null = null;
  let pendingResolve: (() => void) | null = null;
  let pendingReject: ((err: unknown) => void) | null = null;
  let pendingPromise: Promise<void> | null = null;
  let writeInFlight: Promise<void> | null = null;
  // Track the last state we wrote — we compare against the current
  // stateCell value to avoid writing a byte-identical duplicate
  // just because a peer patch echoed back to us via subscribe.
  let lastWrittenBytes = "";

  // ------------------------------------------------------------
  // Initial load
  // ------------------------------------------------------------
  const initialLoad = options.skipInitialLoad
    ? Promise.resolve()
    : loadInitial().catch(onError);

  async function loadInitial(): Promise<void> {
    const meta = await doc.getMetadata();
    trackedVersion = meta.version;
    if (meta.version === 0n) {
      // Freshly created document — no state to load. Track version
      // and let the first write bump it.
      return;
    }
    const bytes = await doc.load();
    if (bytes.length === 0) return;
    const state = parseState(bytes);
    editor.deserialize(state);
    lastWrittenBytes = stringifyEditorState(state);
  }

  // ------------------------------------------------------------
  // Outgoing writes — debounced editor -> applyPatch
  // ------------------------------------------------------------
  const cell = editor.stateCell();
  const unsubscribeCell = cell.subscribe(() => {
    if (disposed) return;
    scheduleWrite();
  });

  function scheduleWrite(): void {
    if (disposed) return;
    if (pendingTimer) clearTimeout(pendingTimer);
    if (!pendingPromise) {
      pendingPromise = new Promise((res, rej) => {
        pendingResolve = res;
        pendingReject = rej;
      });
      // Swallow the outer promise so scheduleWrite() callers who
      // don't chain don't produce an unhandled rejection when the
      // write eventually fails and no `onError` handler catches.
      pendingPromise.catch(() => {});
    }
    if (debounceMs === 0) {
      // Immediate — still async so callers who `scheduleWrite()`
      // in a synchronous loop see coalescing.
      pendingTimer = setTimeout(() => {
        pendingTimer = null;
        runWrite();
      }, 0);
    } else {
      pendingTimer = setTimeout(() => {
        pendingTimer = null;
        runWrite();
      }, debounceMs);
    }
  }

  function runWrite(): void {
    // If a write is already in flight, queue the next one — it will
    // pick up whatever the editor has NOW when it runs.
    if (writeInFlight) {
      writeInFlight = writeInFlight.then(() => {
        return doAndSettle();
      });
      return;
    }
    writeInFlight = doAndSettle().finally(() => {
      writeInFlight = null;
    });
  }

  async function doAndSettle(): Promise<void> {
    const currentResolve = pendingResolve;
    const currentReject = pendingReject;
    pendingResolve = null;
    pendingReject = null;
    pendingPromise = null;
    try {
      const state = editor.serialize();
      const bytes = stringifyEditorState(state);
      if (bytes === lastWrittenBytes) {
        currentResolve?.();
        return;
      }
      const payload = encoder.encode(bytes);
      // Mark BEFORE the applyPatch so the subscribe echo arriving
      // after the fan-out is recognized as ours. If the write fails
      // we swap the value back — a subsequent edit's fingerprint
      // will overwrite this anyway.
      const prevWrittenBytes = lastWrittenBytes;
      lastWrittenBytes = bytes;
      let expected = trackedVersion ?? undefined;
      let newVersion: bigint;
      try {
        try {
          newVersion = await doc.applyPatch(payload, expected);
        } catch (err) {
          if (isConflictError(err)) {
            // Reload + one retry — pull the latest state from the
            // store, merge it into the editor, then re-attempt the
            // write against the fresh version.
            await refreshFromStore();
            expected = trackedVersion ?? undefined;
            newVersion = await doc.applyPatch(payload, expected);
            // refreshFromStore updated lastWrittenBytes to whatever
            // the store had; re-mark the retry payload as ours.
            lastWrittenBytes = bytes;
          } else {
            throw err;
          }
        }
      } catch (err) {
        // Restore the fingerprint so we don't wrongly filter an
        // incoming patch that happens to match our failed attempt.
        lastWrittenBytes = prevWrittenBytes;
        throw err;
      }
      trackedVersion = newVersion;
      onWrite?.(newVersion, state);
      currentResolve?.();
    } catch (err) {
      currentReject?.(err);
      onError(err);
    }
  }

  async function refreshFromStore(): Promise<void> {
    const meta = await doc.getMetadata();
    trackedVersion = meta.version;
    if (meta.version === 0n) return;
    const bytes = await doc.load();
    if (bytes.length === 0) return;
    const state = parseState(bytes);
    editor.deserialize(state);
    lastWrittenBytes = stringifyEditorState(state);
  }

  // ------------------------------------------------------------
  // Incoming patches — subscribe -> deserialize
  // ------------------------------------------------------------
  let subscription: Subscription | null = null;
  void initialLoad.then(() => {
    if (disposed) return;
    subscription = doc.subscribe();
    void runSubscribeLoop();
  });

  async function runSubscribeLoop(): Promise<void> {
    const sub = subscription;
    if (!sub) return;
    while (!disposed) {
      let bytes: Uint8Array;
      try {
        bytes = await sub.next();
      } catch (err) {
        if (disposed) return;
        onError(err);
        return;
      }
      if (disposed) return;
      const asString = decoder.decode(bytes);
      if (asString === lastWrittenBytes) {
        // This is our own write echoing back — no-op.
        continue;
      }
      try {
        const state = parseState(bytes);
        editor.deserialize(state);
        lastWrittenBytes = asString;
        // Bump the tracked version — a subsequent write uses this
        // as `expected-version` and will therefore succeed rather
        // than immediately conflicting.
        try {
          const meta = await doc.getMetadata();
          trackedVersion = meta.version;
        } catch {
          // If metadata fetch fails, don't tear down the loop —
          // the next iteration will still function; a subsequent
          // write may conflict-retry, which is safe.
        }
        onIncoming?.(state);
      } catch (err) {
        onError(err);
      }
    }
  }

  return {
    version: () => trackedVersion,
    async flush(): Promise<void> {
      if (pendingTimer) {
        clearTimeout(pendingTimer);
        pendingTimer = null;
        runWrite();
      }
      // Wait for the in-flight write to complete.
      if (writeInFlight) await writeInFlight;
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      if (pendingTimer) {
        clearTimeout(pendingTimer);
        pendingTimer = null;
      }
      unsubscribeCell();
      if (subscription) {
        subscription.close();
        subscription = null;
      }
    },
  };
}

function parseState(bytes: Uint8Array): SerializedEditorState {
  const text = decoder.decode(bytes);
  const parsed = JSON.parse(text) as SerializedEditorState;
  return parsed;
}

function isConflictError(err: unknown): boolean {
  if (!(err instanceof Error)) return false;
  return err.name === "DocumentConflictError";
}
