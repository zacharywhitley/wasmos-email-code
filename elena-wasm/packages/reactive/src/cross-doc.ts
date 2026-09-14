// @vela/reactive — cross-document cell sync.
//
// D-014 Phase-2 extension: two tabs (or two frames of the same
// origin, or the page and a service-worker context that can post
// through BroadcastChannel) share a reactive cell. Local updates
// propagate; remote updates arrive as if a local `.set()` happened,
// with a loop guard so the receiving tab does NOT immediately
// re-broadcast.
//
// Public API:
//
//   syncAcrossDocuments("cartTotal", { channel?: BroadcastChannel })
//     → { dispose(): void }
//
// where "cartTotal" is the name of a cell registered on
// `window.vela.cells` (typically by a prior `data-compute` or a JS
// `installGlobal().cells["cartTotal"] = compute(...)`).
//
// Loop guard: every broadcast carries an `originId` (a UUID minted
// per sync-handle instance) and a monotonically-increasing `version`.
// Messages whose `originId` matches ours are dropped — this is how a
// remote update we just applied doesn't bounce back and re-broadcast.
//
// Transport priority:
//   1. `options.channel` (caller-provided — tests hand in a paired
//      mock so a single process can simulate two tabs).
//   2. Global `BroadcastChannel` if available. Channel name is
//      `vela:reactive:sync:${cellKey}` — namespaced so multiple cells
//      don't collide, and prefixed so a page's other BC uses stay
//      independent.
//   3. `localStorage` `storage` event as a fallback. This works in
//      every browser back to IE 8 for cross-tab (same-origin)
//      signaling; the sender writes a JSON payload under a
//      namespaced key, other tabs receive a `storage` event with
//      newValue set.
//
// The transport is chosen once at `syncAcrossDocuments` invocation;
// there is no runtime switching. If neither BroadcastChannel nor
// localStorage is available (e.g. an SSR host or a sandboxed iframe
// with storage disabled), the sync degrades to a no-op — the local
// cell continues to work; only the cross-doc leg is silently
// disabled. This matches D-014 constraint 6 ("removing Vela
// degrades, doesn't destroy").
//
// JSON serialization: values are round-tripped through JSON. Cells
// carrying functions / DOM nodes / cyclic structures are out of
// scope — cross-doc sync is for primitive state (strings, numbers,
// plain objects). Constraint enforced at authoring time by the
// caller: if you're broadcasting a cell, its value has to be
// JSON-serializable.

import type { ReadonlyCell, Cell } from "./graph.js";
import { installGlobal } from "./bootstrap.js";

interface Payload {
  /** UUID per sync-handle instance — filters own echoes. */
  originId: string;
  /** Monotonic version stamp per origin — future: conflict resolution. */
  version: number;
  /** JSON-encoded cell value. */
  value: unknown;
}

export interface SyncHandle {
  /** Stop broadcasting and receiving. Idempotent. */
  dispose(): void;
}

export interface SyncOptions {
  /** Injected transport. Tests supply a paired mock to simulate two tabs. */
  channel?: BroadcastChannelLike;
}

/**
 * Structural type — only the surface `syncAcrossDocuments` actually
 * uses. Lets tests supply a paired mock without importing the DOM
 * `BroadcastChannel` constructor.
 */
export interface BroadcastChannelLike {
  postMessage(data: unknown): void;
  addEventListener(type: "message", listener: (ev: MessageEvent) => void): void;
  removeEventListener(type: "message", listener: (ev: MessageEvent) => void): void;
  close(): void;
}

let originCounter = 0;

function mintOriginId(): string {
  // Randomness + counter — enough to distinguish sync handles in the
  // same tab (via counter) AND across tabs (via randomness). Not a
  // cryptographic identifier; collision resistance in the birthday-
  // paradox sense is sufficient for the "which tab authored this
  // update" use case.
  originCounter += 1;
  const rand = Math.random().toString(36).slice(2, 10);
  const time = Date.now().toString(36);
  return `${rand}-${time}-${originCounter}`;
}

/**
 * Wire the cell registered under `window.vela.cells[cellKey]` to
 * broadcast local updates and receive remote ones. Returns a handle
 * whose `.dispose()` tears down transport listeners.
 *
 * Throws if the named cell does not exist on `window.vela.cells` —
 * per D-014 "authoring failures should be synchronous," a typo in
 * the key should surface at authoring time, not silently as a
 * no-op sync.
 */
export function syncAcrossDocuments(
  cellKey: string,
  options: SyncOptions = {},
): SyncHandle {
  const g = installGlobal();
  const cell = g.cells[cellKey] as Cell<unknown> | undefined;
  if (!cell) {
    throw new Error(
      `@vela/reactive: syncAcrossDocuments('${cellKey}') — no cell registered under 'window.vela.cells.${cellKey}'`,
    );
  }
  // Compute cells expose `.set` as a function that throws on invocation
  // (see makeComputedCell — it's read-only by construction). Probe
  // with an identity write: for a value cell, `.set(current)` is a
  // no-op via the Object.is check; for a compute cell, it throws
  // immediately. Catching that here surfaces the authoring mistake
  // synchronously instead of deferring the failure to the first
  // remote message.
  try {
    cell.set(cell.get());
  } catch {
    throw new Error(
      `@vela/reactive: syncAcrossDocuments('${cellKey}') — cell is read-only (probably a compute cell); wrap the source with a value cell to sync it`,
    );
  }

  const originId = mintOriginId();
  let localVersion = 0;
  // Suppression flag — set while we're applying a remote update so
  // our own subscribe callback doesn't re-broadcast.
  let applyingRemote = false;

  const transport = pickTransport(cellKey, options);

  const broadcast = (value: unknown): void => {
    if (applyingRemote) return;
    localVersion += 1;
    const payload: Payload = { originId, version: localVersion, value };
    transport.publish(payload);
  };

  const onRemote = (payload: Payload): void => {
    if (payload.originId === originId) return; // our own echo — drop.
    applyingRemote = true;
    try {
      cell.set(payload.value);
    } finally {
      applyingRemote = false;
    }
  };

  transport.subscribe(onRemote);
  const cellUnsub = cell.subscribe(broadcast);

  let disposed = false;
  return {
    dispose(): void {
      if (disposed) return;
      disposed = true;
      cellUnsub();
      transport.close();
    },
  };
}

/**
 * Transport abstraction — normalizes BroadcastChannel, localStorage,
 * or an injected mock onto (publish, subscribe, close). Chosen once
 * per `syncAcrossDocuments` invocation.
 *
 * @internal
 */
interface Transport {
  publish(payload: Payload): void;
  subscribe(listener: (payload: Payload) => void): void;
  close(): void;
}

function pickTransport(cellKey: string, options: SyncOptions): Transport {
  if (options.channel) return bcTransport(options.channel);
  if (typeof BroadcastChannel !== "undefined") {
    const bc = new BroadcastChannel(channelName(cellKey));
    return bcTransport(bc);
  }
  if (typeof localStorage !== "undefined" && typeof window !== "undefined") {
    return storageTransport(cellKey);
  }
  return noopTransport();
}

function channelName(cellKey: string): string {
  return `vela:reactive:sync:${cellKey}`;
}

function storageKey(cellKey: string): string {
  return `vela:reactive:sync:${cellKey}`;
}

function bcTransport(channel: BroadcastChannelLike): Transport {
  let externalListener: ((payload: Payload) => void) | null = null;
  const messageHandler = (ev: MessageEvent): void => {
    if (!externalListener) return;
    const data = ev.data as Payload | undefined;
    if (!data || typeof data.originId !== "string") return;
    externalListener(data);
  };
  channel.addEventListener("message", messageHandler);
  return {
    publish(payload: Payload): void {
      channel.postMessage(payload);
    },
    subscribe(listener: (payload: Payload) => void): void {
      externalListener = listener;
    },
    close(): void {
      channel.removeEventListener("message", messageHandler);
      externalListener = null;
      try {
        channel.close();
      } catch {
        // Some environments (or already-closed channels) throw on
        // .close(); tolerated because dispose() is idempotent.
      }
    },
  };
}

function storageTransport(cellKey: string): Transport {
  const key = storageKey(cellKey);
  let externalListener: ((payload: Payload) => void) | null = null;
  const handler = (ev: StorageEvent): void => {
    if (ev.key !== key) return;
    if (!ev.newValue) return;
    let payload: Payload;
    try {
      payload = JSON.parse(ev.newValue) as Payload;
    } catch {
      return;
    }
    if (!payload || typeof payload.originId !== "string") return;
    externalListener?.(payload);
  };
  window.addEventListener("storage", handler);
  return {
    publish(payload: Payload): void {
      // A `storage` event only fires on OTHER windows — the setter's
      // own window doesn't see it. So we don't need self-echo
      // filtering at the transport layer for this path.
      try {
        localStorage.setItem(key, JSON.stringify(payload));
      } catch {
        // Quota / disabled storage — silent, per constraint 6.
      }
    },
    subscribe(listener: (payload: Payload) => void): void {
      externalListener = listener;
    },
    close(): void {
      window.removeEventListener("storage", handler);
      externalListener = null;
    },
  };
}

function noopTransport(): Transport {
  return {
    publish(): void {
      // No transport available — local cell still works; cross-doc
      // leg is silently disabled.
    },
    subscribe(): void {
      // Nothing to subscribe to.
    },
    close(): void {
      // Nothing to close.
    },
  };
}

/**
 * Test helper — mint a pair of `BroadcastChannelLike` mocks that
 * relay messages to each other. Each is passed as `options.channel`
 * to a separate `syncAcrossDocuments` invocation to simulate two tabs.
 *
 * @internal — public only for use in this package's own tests.
 */
export function __pairedChannelsForTests(): [BroadcastChannelLike, BroadcastChannelLike] {
  type Listener = (ev: MessageEvent) => void;
  const listenersA: Set<Listener> = new Set();
  const listenersB: Set<Listener> = new Set();

  const makeSide = (myListeners: Set<Listener>, peerListeners: Set<Listener>): BroadcastChannelLike => {
    let closed = false;
    return {
      postMessage(data: unknown): void {
        if (closed) return;
        const ev = { data } as MessageEvent;
        // Deliver asynchronously (microtask) to more faithfully mimic
        // BroadcastChannel semantics — same-turn side effects don't
        // race with each other via a synchronous callback chain.
        queueMicrotask(() => {
          for (const l of peerListeners) l(ev);
        });
      },
      addEventListener(type: "message", listener: Listener): void {
        if (type !== "message") return;
        myListeners.add(listener);
      },
      removeEventListener(type: "message", listener: Listener): void {
        if (type !== "message") return;
        myListeners.delete(listener);
      },
      close(): void {
        closed = true;
        myListeners.clear();
      },
    };
  };

  return [makeSide(listenersA, listenersB), makeSide(listenersB, listenersA)];
}
