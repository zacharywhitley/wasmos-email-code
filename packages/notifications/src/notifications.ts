// @wasmos/notifications runtime — the JS-side mirror of the WIT
// `wasmos:notifications/notifications` interface + an in-memory
// reference provider mirroring the Rust reference in
// `crates/wasmos-notifications`.
//
// Central design shape:
//
//   The WIT `notifications` interface exposes six verbs
//   (`post` / `mark-read` / `mark-all-read` / `list-notifications`
//   / `delete-notification` / `subscribe`) plus a `subscription`
//   resource. JS callers consume them behind an async surface (a
//   real provider drives I/O — network round-trip to a componentised
//   backend, a remote WasmOS instance, a cross-node fan); a pure
//   in-memory provider trivially satisfies the async signature.
//
//   `createInMemoryNotifications(options?)` returns a `Notifications`
//   implementation that mirrors the Rust reference — same title +
//   body validation, same principal indexing, same delete-idempotence
//   semantics, same broadcast-fan-to-every-subscriber behaviour. The
//   two references stay in lockstep so a caller can port a fixture
//   between languages without behavioural drift.
//
//   BroadcastChannel cross-tab fan-out is opt-in (`options.channel`
//   OR `options.channelName`). When enabled, every accepted `post`
//   in tab A replays in tabs B / C / ... via the same store instance
//   as a `post` came from those tabs; every subscriber in every tab
//   sees the fan. Loop-guard: every message carries an `originId`
//   minted per store instance so a receiver doesn't re-broadcast its
//   own echo. Same pattern @vela/reactive/cross-doc uses.

import type {
  ListOptions,
  Notification,
  NotificationError,
  PostRequest,
  Severity,
} from "./types.js";

/**
 * Maximum UTF-8 byte length of a valid title. Anything longer is
 * rejected with `NotificationError::InvalidPost`. Mirrors the
 * `MAX_TITLE_BYTES` constant in `crates/wasmos-notifications/src/lib.rs`
 * and the "≤256 bytes" clause on `post-request.title` in the WIT.
 */
export const MAX_TITLE_BYTES = 256;

/**
 * Maximum UTF-8 byte length of a valid body. Anything longer is
 * rejected with `NotificationError::InvalidPost`. Mirrors the
 * `MAX_BODY_BYTES` constant in the Rust reference.
 */
export const MAX_BODY_BYTES = 4096;

/**
 * Server-side default limit on `listNotifications` when the caller
 * passes `limit: undefined`. Matches `DEFAULT_LIST_LIMIT` in the
 * Rust reference.
 */
export const DEFAULT_LIST_LIMIT = 100;

/**
 * Server-side hard cap on `listNotifications` — even if the caller
 * passes a larger `limit`, the response is truncated at this value.
 * Matches `MAX_LIST_LIMIT` in the Rust reference.
 */
export const MAX_LIST_LIMIT = 1000;

/**
 * Default BroadcastChannel name for cross-tab fan-out. Callers who
 * host multiple independent notification stores in the same origin
 * override via `options.channelName`.
 */
export const DEFAULT_CHANNEL_NAME = "wasmos-notifications-sync";

/**
 * JS-side counterpart to `wasmos:notifications/notifications`. Six
 * verbs, all async — real providers drive I/O, and a pure in-memory
 * provider trivially satisfies the async signature.
 *
 * Errors surface as thrown values. Providers SHOULD throw the result
 * of `toError(err)` on the raw WIT error so `.name` reflects the
 * variant tag and callers can `switch` on it without string-matching
 * the message.
 */
export interface Notifications {
  /**
   * Post a new notification. Returns the assigned id + full record
   * (with provider-minted `id` + `createdAtMs` + `read: false`).
   * Fans through every open subscription whose principal matches
   * `request.targetPrincipal` OR every subscription when
   * `request.targetPrincipal` is `undefined` (broadcast).
   *
   * Throws `InvalidPost` on empty / oversize title, oversize body,
   * or empty source.
   */
  post(request: PostRequest): Promise<Notification>;

  /**
   * Mark a specific notification as read. Idempotent — marking an
   * already-read notification is a success no-op. Throws
   * `NotFound` if no notification with that id exists.
   */
  markRead(id: string): Promise<void>;

  /**
   * Mark every notification targeted at `principal` (or broadcast)
   * as read. Returns the count of newly-marked notifications
   * (0 is a legitimate success — the caller had nothing unread).
   * Never throws `NotFound`.
   */
  markAllRead(principal: string): Promise<number>;

  /**
   * List notifications for `principal` — the union of (a) directed
   * (`targetPrincipal === principal`) and (b) broadcasts
   * (`targetPrincipal === undefined`) — subject to `options`.
   * Sorted by `createdAtMs` ascending.
   */
  listNotifications(principal: string, options?: ListOptions): Promise<Notification[]>;

  /**
   * Delete a notification. Idempotent — deleting a non-existent id
   * is a success no-op (see the WIT module doc's "delete is
   * idempotent" note).
   */
  deleteNotification(id: string): Promise<void>;

  /**
   * Subscribe to notifications targeted at `principal` (or
   * broadcasts). Returns a `Subscription` handle scoped to this
   * principal.
   */
  subscribe(principal: string): Subscription;
}

/**
 * JS-side counterpart to `wasmos:notifications/notifications#subscription`.
 *
 * `next()` resolves to the next accepted notification delivered to
 * the subscribed principal (or a broadcast). On caller-initiated
 * `close()`, every subsequent `next()` rejects with the store's
 * `Internal("subscription closed")` error. `Symbol.asyncDispose`
 * lets callers use `await using` on runtimes that support explicit
 * resource management.
 */
export interface Subscription {
  next(): Promise<Notification>;
  close(): void;
  [Symbol.asyncDispose]?(): Promise<void>;
}

/**
 * Options for `createInMemoryNotifications`. Every field is optional;
 * default construction produces an in-memory store using the system
 * wall clock + `crypto.randomUUID()` ids and no cross-tab fan-out.
 */
export interface InMemoryNotificationsOptions {
  /**
   * Pin the epoch-millis clock to a caller-supplied source. Used by
   * tests to make timestamp assertions deterministic (the default
   * reads `Date.now()`).
   */
  now?: () => number;
  /**
   * Override the id generator. Default mints a fresh v4 UUID per
   * call via `crypto.randomUUID()` where available, falling back to
   * a Math.random()-shaped id (non-crypto — matches
   * `@wasmos/rich-text-doc` fallback). Tests inject a sequential
   * counter so ids are predictable.
   */
  nextId?: () => string;
  /**
   * Enable cross-tab fan-out via BroadcastChannel. Two possibilities:
   *
   * - `channel: BroadcastChannelLike` — a caller-supplied channel
   *   the store publishes into + subscribes from. Tests pair two
   *   mocks with `__pairedChannelsForTests` to simulate two tabs
   *   without a real BroadcastChannel.
   * - `channelName: string` — the store constructs a global
   *   `BroadcastChannel(channelName)`. Default name is
   *   `DEFAULT_CHANNEL_NAME`. A caller who wants cross-tab sync
   *   under the default name passes `{ channelName:
   *   DEFAULT_CHANNEL_NAME }` or `{}` with `enableCrossTab: true`.
   *
   * Precedence: `channel` > `channelName` > no channel.
   */
  channel?: BroadcastChannelLike;
  /** See `channel`. */
  channelName?: string;
  /**
   * Set `true` to force cross-tab wiring on the default channel name
   * without spelling out `channelName`. Ignored if `channel` or
   * `channelName` is present.
   */
  enableCrossTab?: boolean;
}

/**
 * Structural type — only the surface the store actually uses. Lets
 * tests supply a paired mock without importing the DOM
 * `BroadcastChannel` constructor. Same shape @vela/reactive/cross-doc
 * uses.
 */
export interface BroadcastChannelLike {
  postMessage(data: unknown): void;
  addEventListener(type: "message", listener: (ev: MessageEvent) => void): void;
  removeEventListener(type: "message", listener: (ev: MessageEvent) => void): void;
  close(): void;
}

// ---------------------------------------------------------------------------
// toError — every WIT variant maps to a distinctly-named Error
// ---------------------------------------------------------------------------

/**
 * Turn a WIT-shape `NotificationError` variant into a JS `Error`
 * whose `.name` reflects the variant tag. Providers that surface
 * failures through the JS interface use standard `throw` semantics;
 * this helper is the recommended lift for provider authors so
 * consumer code can `switch` on `.name` without string-matching
 * the message.
 */
export function toError(err: NotificationError): Error {
  const message = errorMessage(err);
  const e = new Error(message);
  switch (err.tag) {
    case "not-found":
      e.name = "NotificationNotFoundError";
      break;
    case "permission-denied":
      e.name = "NotificationPermissionDeniedError";
      break;
    case "invalid-post":
      e.name = "NotificationInvalidPostError";
      break;
    case "internal":
      e.name = "NotificationInternalError";
      break;
  }
  return e;
}

function errorMessage(err: NotificationError): string {
  switch (err.tag) {
    case "not-found":
      return `notifications: id not found: ${err.val}`;
    case "permission-denied":
      return `notifications: permission denied for id: ${err.val}`;
    case "invalid-post":
      return `notifications: invalid post: ${err.val}`;
    case "internal":
      return `notifications: internal error: ${err.val}`;
  }
}

// ---------------------------------------------------------------------------
// Validation — mirrors the Rust reference's rules
// ---------------------------------------------------------------------------

const encoder = new TextEncoder();

function validatePost(request: PostRequest): void {
  if (request.title.length === 0) {
    throw toError({ tag: "invalid-post", val: "empty title" });
  }
  const titleBytes = encoder.encode(request.title).length;
  if (titleBytes > MAX_TITLE_BYTES) {
    throw toError({
      tag: "invalid-post",
      val: `title exceeds ${MAX_TITLE_BYTES}-byte limit: ${titleBytes} bytes`,
    });
  }
  if (request.body !== undefined) {
    const bodyBytes = encoder.encode(request.body).length;
    if (bodyBytes > MAX_BODY_BYTES) {
      throw toError({
        tag: "invalid-post",
        val: `body exceeds ${MAX_BODY_BYTES}-byte limit: ${bodyBytes} bytes`,
      });
    }
  }
  if (request.source.length === 0) {
    throw toError({ tag: "invalid-post", val: "empty source" });
  }
}

// ---------------------------------------------------------------------------
// Cross-tab fan — shared payload shape
// ---------------------------------------------------------------------------

/** Wire payload for cross-tab fan. Discriminated on `type`. */
interface CrossTabPayload {
  /** UUID per store instance — filters own echoes. */
  originId: string;
  /** Every touch that should reflect across tabs. */
  type: "post" | "mark-read" | "mark-all-read" | "delete";
  /** Payload — shape depends on `type`. */
  data: unknown;
}

// ---------------------------------------------------------------------------
// In-memory reference provider
// ---------------------------------------------------------------------------

interface SubscriberState {
  principal: string;
  queue: Notification[];
  waiter?: { resolve: (n: Notification) => void; reject: (err: unknown) => void };
  closed: boolean;
  pendingError?: unknown;
}

/**
 * In-memory reference implementation of `Notifications`. Mirrors the
 * Rust reference in `crates/wasmos-notifications` — same validation,
 * same broadcast-fan-to-every-subscriber semantics, same
 * delete-idempotence, same list-ordering + limits + filters.
 *
 * The store is backed by a `Map<NotificationId, Notification>`;
 * every mutation runs synchronously in the returned Promise (the JS
 * event loop provides the async surface for free). The store COPIES
 * the notification on delivery through subscriptions so a downstream
 * mutation of the delivered notification does not leak into other
 * subscribers or the store's copy.
 *
 * Two independent calls to `createInMemoryNotifications()` produce
 * INDEPENDENT stores unless they share a cross-tab channel — this is
 * the opposite of the Rust reference, which shares an `Arc` across
 * `Clone` copies. JS callers who want a shared store within one tab
 * keep a single handle and pass it around by reference; callers who
 * want a shared store ACROSS tabs opt into cross-tab wiring via
 * `options.channel`, `options.channelName`, or `enableCrossTab`.
 */
export function createInMemoryNotifications(
  options: InMemoryNotificationsOptions = {},
): Notifications {
  const now = options.now ?? (() => Date.now());
  const nextId = options.nextId ?? defaultUuidLike;
  const originId = defaultUuidLike();
  const byId = new Map<string, Notification>();
  // Per-principal indices + special "" key for broadcasts.
  const subscribers = new Set<SubscriberState>();
  const channel = pickChannel(options);
  // Loop guard — set true while applying a remote update so our own
  // apply doesn't re-broadcast.
  let applyingRemote = false;

  function nowMs(): bigint {
    return BigInt(Math.floor(now()));
  }

  function principalMatches(sub: SubscriberState, n: Notification): boolean {
    // A broadcast (targetPrincipal === undefined) fans to every
    // subscriber; a directed post fans only to matching principal.
    return n.targetPrincipal === undefined || n.targetPrincipal === sub.principal;
  }

  function fanToSubscribers(n: Notification): void {
    for (const sub of subscribers) {
      if (sub.closed) continue;
      if (!principalMatches(sub, n)) continue;
      // Copy per subscriber so a downstream mutation of the
      // delivered notification never leaks.
      const copy = { ...n };
      const w = sub.waiter;
      if (w) {
        sub.waiter = undefined;
        w.resolve(copy);
      } else {
        sub.queue.push(copy);
      }
    }
  }

  function applyPost(n: Notification): void {
    byId.set(n.id, n);
    fanToSubscribers(n);
  }

  function applyMarkRead(id: string): void {
    const n = byId.get(id);
    if (n) {
      byId.set(id, { ...n, read: true });
    }
  }

  function applyMarkAllRead(principal: string): void {
    for (const [id, n] of byId) {
      if (!n.read && principalMatches({ principal, queue: [], closed: false }, n)) {
        byId.set(id, { ...n, read: true });
      }
    }
  }

  function applyDelete(id: string): void {
    byId.delete(id);
  }

  function broadcastCrossTab(payload: CrossTabPayload): void {
    if (!channel) return;
    if (applyingRemote) return;
    try {
      channel.postMessage(payload);
    } catch {
      // Some environments (or closed channels) throw on
      // postMessage; tolerated — the local store still works.
    }
  }

  if (channel) {
    channel.addEventListener("message", (ev) => {
      const data = ev.data as CrossTabPayload | undefined;
      if (!data || typeof data.originId !== "string") return;
      if (data.originId === originId) return;
      applyingRemote = true;
      try {
        switch (data.type) {
          case "post":
            applyPost(data.data as Notification);
            break;
          case "mark-read":
            applyMarkRead(data.data as string);
            break;
          case "mark-all-read":
            applyMarkAllRead(data.data as string);
            break;
          case "delete":
            applyDelete(data.data as string);
            break;
        }
      } finally {
        applyingRemote = false;
      }
    });
  }

  const store: Notifications = {
    async post(request) {
      validatePost(request);
      const id = nextId();
      const n: Notification = {
        id,
        severity: request.severity,
        title: request.title,
        body: request.body,
        source: request.source,
        targetPrincipal: request.targetPrincipal,
        actionUrl: request.actionUrl,
        createdAtMs: nowMs(),
        read: false,
      };
      applyPost(n);
      broadcastCrossTab({ originId, type: "post", data: n });
      return n;
    },

    async markRead(id) {
      const n = byId.get(id);
      if (!n) {
        throw toError({ tag: "not-found", val: id });
      }
      byId.set(id, { ...n, read: true });
      broadcastCrossTab({ originId, type: "mark-read", data: id });
    },

    async markAllRead(principal) {
      let marked = 0;
      for (const [id, n] of byId) {
        if (!n.read && (n.targetPrincipal === undefined || n.targetPrincipal === principal)) {
          byId.set(id, { ...n, read: true });
          marked += 1;
        }
      }
      if (marked > 0) {
        broadcastCrossTab({ originId, type: "mark-all-read", data: principal });
      }
      return marked;
    },

    async listNotifications(principal, options) {
      const opts = options ?? { onlyUnread: false, limit: undefined, sinceMs: undefined };
      const rawLimit = opts.limit ?? DEFAULT_LIST_LIMIT;
      const limit = Math.min(rawLimit, MAX_LIST_LIMIT);
      const out: Notification[] = [];
      for (const n of byId.values()) {
        // Union: directed at principal OR broadcast.
        if (n.targetPrincipal !== undefined && n.targetPrincipal !== principal) continue;
        if (opts.onlyUnread && n.read) continue;
        if (opts.sinceMs !== undefined && n.createdAtMs < opts.sinceMs) continue;
        out.push(n);
      }
      // Ascending by createdAtMs; break ties by id so results are
      // deterministic even under a fixed clock (matches the Rust
      // reference's ordering).
      out.sort((a, b) => {
        if (a.createdAtMs < b.createdAtMs) return -1;
        if (a.createdAtMs > b.createdAtMs) return 1;
        if (a.id < b.id) return -1;
        if (a.id > b.id) return 1;
        return 0;
      });
      if (out.length > limit) out.length = limit;
      return out;
    },

    async deleteNotification(id) {
      // Idempotent — deleting a non-existent id is a success no-op.
      const existed = byId.delete(id);
      if (existed) {
        broadcastCrossTab({ originId, type: "delete", data: id });
      }
    },

    subscribe(principal) {
      const state: SubscriberState = {
        principal,
        queue: [],
        closed: false,
      };
      subscribers.add(state);

      const closeSub = () => {
        if (state.closed) return;
        state.closed = true;
        const w = state.waiter;
        if (w) {
          state.waiter = undefined;
          w.reject(toError({ tag: "internal", val: "subscription closed" }));
        }
        subscribers.delete(state);
      };

      const sub: Subscription = {
        next(): Promise<Notification> {
          if (state.closed) {
            if (state.pendingError) {
              const err = state.pendingError;
              state.pendingError = undefined;
              return Promise.reject(err);
            }
            return Promise.reject(
              toError({ tag: "internal", val: "subscription closed" }),
            );
          }
          if (state.queue.length > 0) {
            return Promise.resolve(state.queue.shift()!);
          }
          return new Promise<Notification>((resolve, reject) => {
            state.waiter = { resolve, reject };
          });
        },
        close(): void {
          closeSub();
        },
        async [Symbol.asyncDispose](): Promise<void> {
          closeSub();
        },
      };
      return sub;
    },
  };
  return store;
}

// ---------------------------------------------------------------------------
// Channel resolution
// ---------------------------------------------------------------------------

function pickChannel(options: InMemoryNotificationsOptions): BroadcastChannelLike | undefined {
  if (options.channel) return options.channel;
  const name =
    options.channelName ?? (options.enableCrossTab ? DEFAULT_CHANNEL_NAME : undefined);
  if (!name) return undefined;
  if (typeof BroadcastChannel === "undefined") return undefined;
  return new BroadcastChannel(name);
}

// ---------------------------------------------------------------------------
// Default id source — matches @wasmos/rich-text-doc
// ---------------------------------------------------------------------------

function defaultUuidLike(): string {
  const c: { randomUUID?: () => string } | undefined =
    typeof globalThis === "object"
      ? (globalThis as { crypto?: { randomUUID?: () => string } }).crypto
      : undefined;
  if (c && typeof c.randomUUID === "function") return c.randomUUID();
  const hex = (n: number) =>
    Math.floor(Math.random() * 0x1_0000_0000)
      .toString(16)
      .padStart(8, "0")
      .slice(0, n);
  return `${hex(8)}-${hex(4)}-${hex(4)}-${hex(4)}-${hex(8)}${hex(4)}`;
}

// ---------------------------------------------------------------------------
// Test helper — paired BroadcastChannel mocks for cross-tab simulation
// ---------------------------------------------------------------------------

/**
 * Mint a pair of `BroadcastChannelLike` mocks that relay messages to
 * each other. Each is passed as `options.channel` to a separate
 * `createInMemoryNotifications` call to simulate two tabs sharing
 * one logical store. Same pattern
 * `@vela/reactive/cross-doc::__pairedChannelsForTests` uses.
 *
 * @internal — public only for use in this package's own tests + the
 * worked example's demo of cross-tab sync.
 */
export function __pairedChannelsForTests(): [BroadcastChannelLike, BroadcastChannelLike] {
  type Listener = (ev: MessageEvent) => void;
  const listenersA: Set<Listener> = new Set();
  const listenersB: Set<Listener> = new Set();

  const makeSide = (
    myListeners: Set<Listener>,
    peerListeners: Set<Listener>,
  ): BroadcastChannelLike => {
    let closed = false;
    return {
      postMessage(data: unknown): void {
        if (closed) return;
        const ev = { data } as MessageEvent;
        // Deliver asynchronously (microtask) to mimic real BC
        // semantics — same-turn side effects don't race with each
        // other via a synchronous callback chain.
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
