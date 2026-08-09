// @wasmos/rich-text-doc runtime — the JS-side mirror of the WIT
// `wasmos:rich-text-doc/rich-text-doc` interface + an in-memory
// reference provider mirroring the Rust reference in
// `crates/wasmos-rich-text-doc`.
//
// Central design shape:
//
//   The WIT `rich-text-doc` interface exposes two resources
//   (document + subscription) plus three store-level verbs
//   (list-documents / create-document / delete-document). JS
//   callers consume them behind an async surface (a real provider
//   drives I/O — network round-trip to a componentised backend, a
//   remote WasmOS instance, a CRDT sync layer); a pure in-memory
//   provider trivially satisfies the async signature.
//
//   `createInMemoryDocumentStore(options?)` returns a
//   `RichTextDocStore` implementation that mirrors the Rust
//   reference — same title validation, same optimistic-concurrency
//   semantics, same monotonic version bumping, same per-document
//   subscription fan-out via a `postMessage`-style JS event loop.
//   The two references stay in lockstep so a caller can port a
//   fixture between languages without behavioural drift.
//
//   `subscribeWithCallbacks(subscription, callbacks)` adapts the
//   pull-based `Subscription` into a callback stream — the same
//   pattern `@wasmos/dataset`'s `subscribeWithCallbacks` uses.

import type {
  DocError,
  DocumentId,
  DocumentMetadata,
  Patch,
  Version,
} from "./types.js";

/**
 * Maximum UTF-8 byte length of a valid title. Anything longer is
 * rejected with `DocError::InvalidTitle`. Mirrors the
 * `MAX_TITLE_BYTES` constant in `crates/wasmos-rich-text-doc/src/store.rs`
 * and the "≤256 bytes" clause on `title` documented in the WIT.
 */
export const MAX_TITLE_BYTES = 256;

/**
 * JS-side counterpart to `wasmos:rich-text-doc/rich-text-doc`. The
 * three store-level verbs (`listDocuments` / `createDocument` /
 * `deleteDocument`) plus four per-document verbs (`getMetadata` /
 * `load` / `applyPatch` / `subscribe`) exposed via a `document(id)`
 * factory that mirrors the WIT `document` resource constructor.
 *
 * Every method is `Promise`-typed because real providers drive I/O
 * (network round-trip to a componentised backend, a remote WasmOS
 * instance, a CRDT sync layer); a pure in-memory provider trivially
 * satisfies the async signature.
 *
 * Errors surface as thrown values. Providers SHOULD throw the
 * result of `toError(err)` on the raw WIT error so `.name` reflects
 * the variant tag and callers can `switch` on it without
 * string-matching the message.
 */
export interface RichTextDocStore {
  /**
   * Enumerate every document's metadata. Sorted by document id in
   * ASCII byte order, ascending. No pagination in v0.1.0.
   */
  listDocuments(): Promise<DocumentMetadata[]>;

  /**
   * Create a new document with `title`. The provider mints a fresh
   * `documentId`, sets `version = 0n`, records `createdAtMs ==
   * updatedAtMs`, and returns the metadata. Fails with
   * `DocError::InvalidTitle` if the title is empty or exceeds
   * `MAX_TITLE_BYTES` UTF-8 bytes.
   */
  createDocument(title: string): Promise<DocumentMetadata>;

  /**
   * Remove a document. Throws `not-found` if the document was not
   * present. Every open subscription for the deleted id sees
   * `not-found` on its next `next()` call.
   */
  deleteDocument(id: DocumentId): Promise<void>;

  /**
   * Bind a handle to `id`. Does NOT probe the backing store for
   * existence — subsequent verbs surface `not-found` if the
   * document does not exist. Mirrors the WIT `document` resource
   * constructor.
   */
  document(id: DocumentId): Document;
}

/**
 * JS-side counterpart to `wasmos:rich-text-doc/rich-text-doc#document`.
 * Bound to a document-id at construction time. Every verb delegates
 * to the parent store.
 */
export interface Document {
  /** The document id this handle is bound to. */
  readonly id: DocumentId;

  /** Fetch the current metadata. Throws `not-found` if the document
   * does not exist. */
  getMetadata(): Promise<DocumentMetadata>;

  /**
   * Load the current serialized state (Lexical `SerializedEditorState`
   * JSON as UTF-8 bytes in Phase A; providers that swap encoding
   * satisfy the same wire). Throws `not-found` if the document does
   * not exist. Bytes are materialised as `Uint8Array` — the
   * JS-idiomatic peer of the WIT `list<u8>`.
   */
  load(): Promise<Uint8Array>;

  /**
   * Apply a patch. If `expectedVersion` is a `bigint`, the patch
   * applies only when the store's current version equals it; else
   * the store throws `conflict` and the caller reconciles.
   * `undefined` is a force update — apply unconditionally. Returns
   * the NEW version on success.
   *
   * Fans the patch through every open subscription for this
   * document so peer editors see the change.
   */
  applyPatch(patch: Uint8Array | number[], expectedVersion?: Version): Promise<Version>;

  /**
   * Subscribe to concurrent edits on this document. Returns a
   * `Subscription` handle whose `next()` yields each accepted patch.
   * The returned handle survives past this `Document` dropping;
   * every accepted patch fans through the store's internal
   * per-document broadcast to every open subscriber.
   */
  subscribe(): Subscription;
}

/**
 * JS-side counterpart to `wasmos:rich-text-doc/rich-text-doc#subscription`.
 *
 * `next()` resolves to the next accepted patch delivered to the
 * subscribed document. On document deletion, `next()` rejects with
 * a `DocumentNotFoundError` and every subsequent `next()` rejects
 * the same way. `close()` is idempotent — calling it twice is a
 * no-op; the `Symbol.asyncDispose` binding lets callers use
 * `await using` syntax on runtimes that support explicit resource
 * management.
 */
export interface Subscription {
  next(): Promise<Uint8Array>;
  close(): void;
  [Symbol.asyncDispose]?(): Promise<void>;
}

/**
 * Callback shape for `subscribeWithCallbacks`. `onInitial` fires
 * ONCE before any `onPatch` — it receives the current serialized
 * state loaded via `document.load()` so the caller has an anchor to
 * apply subsequent patches against. `onPatch` fires 0..N times for
 * each accepted patch. `onError` fires once on any terminal error
 * (document deletion, provider I/O failure) after which the
 * subscription is closed and no further callbacks fire.
 *
 * Every callback is invoked from the pull loop's microtask —
 * throwing from a callback terminates the loop, closes the
 * subscription, and re-raises via `onError` (or via an unhandled
 * promise rejection if no `onError` is registered).
 */
export interface SubscribeCallbacks {
  /** Fires ONCE before any `onPatch`, with the current serialized
   * state loaded eagerly via `document.load()`. Absent to skip the
   * initial load (a caller who already has the state ambient does
   * not pay for a second network round-trip). */
  onInitial?: (state: Uint8Array) => void;
  /** Fires for every accepted patch delivered to the subscribed
   * document. */
  onPatch?: (patch: Uint8Array) => void;
  /** Fired on any terminal error (document deletion, provider
   * disconnect). Not fired on caller-initiated `close()`. */
  onError?: (err: unknown) => void;
}

// ---------------------------------------------------------------------------
// toError — every WIT variant maps to a distinctly-named Error
// ---------------------------------------------------------------------------

/**
 * Turn a WIT-shape `DocError` variant into a JS `Error` whose
 * `.name` reflects the variant tag. Providers that surface failures
 * through the JS interface use standard `throw` semantics; this
 * helper is the recommended lift for provider authors so consumer
 * code can `switch` on `.name` without string-matching the message.
 */
export function toError(err: DocError): Error {
  const message = errorMessage(err);
  const e = new Error(message);
  switch (err.tag) {
    case "not-found":
      e.name = "DocumentNotFoundError";
      break;
    case "permission-denied":
      e.name = "DocumentPermissionDeniedError";
      break;
    case "conflict":
      e.name = "DocumentConflictError";
      break;
    case "invalid-patch":
      e.name = "DocumentInvalidPatchError";
      break;
    case "invalid-title":
      e.name = "DocumentInvalidTitleError";
      break;
    case "internal":
      e.name = "DocumentInternalError";
      break;
  }
  return e;
}

function errorMessage(err: DocError): string {
  switch (err.tag) {
    case "not-found":
      return `rich-text-doc: document not found: ${err.val}`;
    case "permission-denied":
      return `rich-text-doc: permission denied for document: ${err.val}`;
    case "conflict":
      return `rich-text-doc: version conflict on document: ${err.val}`;
    case "invalid-patch":
      return `rich-text-doc: invalid patch: ${err.val}`;
    case "invalid-title":
      return `rich-text-doc: invalid title: ${err.val}`;
    case "internal":
      return `rich-text-doc: internal error: ${err.val}`;
  }
}

// ---------------------------------------------------------------------------
// subscribeWithCallbacks — adapt the pull-based Subscription
// ---------------------------------------------------------------------------

/**
 * Adapter that turns a WIT-shape polling `Subscription` into a
 * callback-driven stream. Optionally fires `onInitial` first with
 * the eagerly-loaded serialized state; then loops on `next()`
 * dispatching each accepted patch to `onPatch`. Terminal errors
 * dispatch to `onError` and close the subscription; caller-initiated
 * `close()` does NOT dispatch to `onError`.
 *
 * The returned `Subscription` wraps the input so a subsequent
 * caller-side `close()` cleanly interrupts the pull loop.
 *
 * The pull loop:
 *
 *   if (onInitial) onInitial(await doc.load());
 *   while (!closed) {
 *     try {
 *       const patch = await sub.next();
 *       onPatch?.(patch);
 *     } catch (err) {
 *       if (!closed) onError?.(err);
 *       closed = true;
 *       sub.close();
 *       break;
 *     }
 *   }
 *
 * Providers whose `next()` blocks until an update is available
 * (streaming, WebSocket) integrate naturally.
 */
export function subscribeWithCallbacks(
  subscription: Subscription,
  callbacks: SubscribeCallbacks,
  document?: Document,
): Subscription {
  let closed = false;
  const originalClose = subscription.close.bind(subscription);
  const wrappedClose = () => {
    if (closed) return;
    closed = true;
    originalClose();
  };
  const wrapped: Subscription = {
    next: subscription.next.bind(subscription),
    close: wrappedClose,
    [Symbol.asyncDispose]: async () => {
      wrappedClose();
    },
  };

  void (async () => {
    try {
      if (callbacks.onInitial) {
        if (!document) {
          throw new Error(
            "subscribeWithCallbacks: onInitial requires a `document` argument to load the initial state",
          );
        }
        const state = await document.load();
        if (!closed) callbacks.onInitial(state);
      }
      while (!closed) {
        const patch = await subscription.next();
        if (closed) break;
        callbacks.onPatch?.(patch);
      }
    } catch (err) {
      if (!closed) {
        closed = true;
        originalClose();
        if (callbacks.onError) callbacks.onError(err);
        else throw err;
      }
    }
  })();

  return wrapped;
}

// ---------------------------------------------------------------------------
// Title + patch validation — mirrors the Rust reference's rules.
// ---------------------------------------------------------------------------

const encoder = new TextEncoder();

function validateTitle(title: string): void {
  if (title.length === 0) {
    throw toError({ tag: "invalid-title", val: "empty title" });
  }
  const byteLen = encoder.encode(title).length;
  if (byteLen > MAX_TITLE_BYTES) {
    throw toError({
      tag: "invalid-title",
      val: `title exceeds ${MAX_TITLE_BYTES}-byte limit: ${byteLen} bytes`,
    });
  }
}

function validatePatch(patch: Uint8Array): void {
  if (patch.length === 0) {
    throw toError({
      tag: "invalid-patch",
      val:
        "patch bytes are empty; the reference requires the patch to carry the full new serialized state (Phase A convention)",
    });
  }
}

function toUint8ArrayCopy(bytes: Uint8Array | number[]): Uint8Array {
  if (bytes instanceof Uint8Array) {
    // Slice so a subsequent caller-side mutation doesn't leak.
    return bytes.slice();
  }
  return Uint8Array.from(bytes);
}

// ---------------------------------------------------------------------------
// Options + factory
// ---------------------------------------------------------------------------

/**
 * Options for `createInMemoryDocumentStore`. Every field is
 * optional; default construction produces a store using the system
 * wall clock, UUID v4 ids, and an empty principal.
 */
export interface InMemoryDocumentStoreOptions {
  /**
   * Pin the epoch-millis clock to a caller-supplied source. Used by
   * tests to make timestamp assertions deterministic (the default
   * reads `Date.now()`).
   */
  now?: () => number;
  /**
   * Override the id generator. Default mints a fresh v4-ish UUID
   * per call. Tests inject a sequential counter so ids are
   * predictable.
   */
  nextId?: () => string;
  /**
   * The principal id recorded on every accepted write. Default is
   * the empty string (the WIT-documented "no principal attached"
   * shape).
   */
  updatedBy?: string;
}

interface StoredDocument {
  metadata: DocumentMetadata;
  state: Uint8Array;
}

interface SubscriberEntry {
  resolve: (patch: Uint8Array) => void;
  reject: (err: unknown) => void;
}

interface PerDocumentChannel {
  queues: Map<Subscription, Uint8Array[]>;
  waiters: Map<Subscription, SubscriberEntry>;
  closedSubscriptions: Set<Subscription>;
}

/**
 * In-memory reference implementation of `RichTextDocStore`. Mirrors
 * the Rust reference in `crates/wasmos-rich-text-doc` — same title
 * validation, same monotonic version bumping, same optimistic-
 * concurrency semantics, same per-document broadcast fan-out.
 *
 * The store is backed by a `Map<DocumentId, StoredDocument>`; every
 * mutation runs synchronously in the returned Promise (the JS event
 * loop provides the async surface for free). Bytes are stored as
 * `Uint8Array`; the store COPIES the caller's bytes on write so a
 * subsequent mutation of the caller's buffer does not leak into the
 * store's copy.
 *
 * Two independent calls to `createInMemoryDocumentStore()` produce
 * INDEPENDENT stores — this is the opposite of the Rust reference,
 * which shares an `Arc` across `Clone` copies. JS callers who want
 * a shared store keep a single handle and pass it around by
 * reference.
 */
export function createInMemoryDocumentStore(
  options: InMemoryDocumentStoreOptions = {},
): RichTextDocStore {
  const now = options.now ?? (() => Date.now());
  const nextId = options.nextId ?? defaultUuidLike;
  const updatedBy = options.updatedBy ?? "";
  const docs = new Map<DocumentId, StoredDocument>();
  const channels = new Map<DocumentId, PerDocumentChannel>();

  function nowMs(): bigint {
    return BigInt(Math.floor(now()));
  }

  function channelFor(id: DocumentId): PerDocumentChannel {
    let ch = channels.get(id);
    if (!ch) {
      ch = {
        queues: new Map(),
        waiters: new Map(),
        closedSubscriptions: new Set(),
      };
      channels.set(id, ch);
    }
    return ch;
  }

  function fanPatch(id: DocumentId, patch: Uint8Array): void {
    const ch = channels.get(id);
    if (!ch) return;
    for (const sub of ch.queues.keys()) {
      if (ch.closedSubscriptions.has(sub)) continue;
      const waiter = ch.waiters.get(sub);
      if (waiter) {
        ch.waiters.delete(sub);
        // Copy per subscriber so a downstream mutation of the
        // delivered buffer never leaks into another subscriber.
        waiter.resolve(patch.slice());
      } else {
        const q = ch.queues.get(sub)!;
        q.push(patch.slice());
      }
    }
  }

  function dropDocument(id: DocumentId): void {
    const ch = channels.get(id);
    if (!ch) return;
    for (const sub of ch.queues.keys()) {
      if (ch.closedSubscriptions.has(sub)) continue;
      const waiter = ch.waiters.get(sub);
      const err = toError({ tag: "not-found", val: id });
      if (waiter) {
        ch.waiters.delete(sub);
        waiter.reject(err);
      } else {
        // Mark closed so a subsequent `next()` awaits on a
        // resolved-reject rather than blocking.
        ch.closedSubscriptions.add(sub);
        // Also stash the pending error so `next()` can pick it up.
        (sub as SubscriptionWithPendingError).__pendingError = err;
      }
    }
    channels.delete(id);
  }

  function makeSubscription(id: DocumentId): Subscription {
    const ch = channelFor(id);
    const sub: Subscription = {
      next(): Promise<Uint8Array> {
        if (ch.closedSubscriptions.has(sub)) {
          const pending = (sub as SubscriptionWithPendingError).__pendingError;
          if (pending) {
            const err = pending;
            (sub as SubscriptionWithPendingError).__pendingError = undefined;
            return Promise.reject(err);
          }
          return Promise.reject(
            toError({ tag: "internal", val: "subscription closed" }),
          );
        }
        const q = ch.queues.get(sub);
        if (q && q.length > 0) {
          return Promise.resolve(q.shift()!);
        }
        return new Promise<Uint8Array>((resolve, reject) => {
          ch.waiters.set(sub, { resolve, reject });
        });
      },
      close(): void {
        if (ch.closedSubscriptions.has(sub)) return;
        ch.closedSubscriptions.add(sub);
        const waiter = ch.waiters.get(sub);
        if (waiter) {
          ch.waiters.delete(sub);
          waiter.reject(
            toError({ tag: "internal", val: "subscription closed" }),
          );
        }
        ch.queues.delete(sub);
      },
      async [Symbol.asyncDispose](): Promise<void> {
        this.close();
      },
    };
    ch.queues.set(sub, []);
    return sub;
  }

  const store: RichTextDocStore = {
    async listDocuments(): Promise<DocumentMetadata[]> {
      const out = [...docs.values()].map((d) => d.metadata);
      out.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
      return out;
    },

    async createDocument(title: string): Promise<DocumentMetadata> {
      validateTitle(title);
      const id = nextId();
      const ts = nowMs();
      const metadata: DocumentMetadata = {
        id,
        title,
        version: 0n,
        createdAtMs: ts,
        updatedAtMs: ts,
        updatedBy,
      };
      docs.set(id, { metadata, state: new Uint8Array() });
      return metadata;
    },

    async deleteDocument(id: DocumentId): Promise<void> {
      if (!docs.delete(id)) {
        throw toError({ tag: "not-found", val: id });
      }
      dropDocument(id);
    },

    document(id: DocumentId): Document {
      return buildDocumentHandle(id);
    },
  };

  function buildDocumentHandle(id: DocumentId): Document {
    return {
      id,

      async getMetadata(): Promise<DocumentMetadata> {
        const doc = docs.get(id);
        if (!doc) throw toError({ tag: "not-found", val: id });
        return doc.metadata;
      },

      async load(): Promise<Uint8Array> {
        const doc = docs.get(id);
        if (!doc) throw toError({ tag: "not-found", val: id });
        // Copy on read so a caller mutating the returned buffer
        // cannot corrupt the store's copy.
        return doc.state.slice();
      },

      async applyPatch(
        patchIn: Uint8Array | number[],
        expectedVersion?: Version,
      ): Promise<Version> {
        const patch = toUint8ArrayCopy(patchIn);
        validatePatch(patch);
        const doc = docs.get(id);
        if (!doc) throw toError({ tag: "not-found", val: id });
        if (expectedVersion !== undefined && doc.metadata.version !== expectedVersion) {
          throw toError({ tag: "conflict", val: id });
        }
        const newVersion = doc.metadata.version + 1n;
        const ts = nowMs();
        const nextMeta: DocumentMetadata = {
          id: doc.metadata.id,
          title: doc.metadata.title,
          version: newVersion,
          createdAtMs: doc.metadata.createdAtMs,
          updatedAtMs: ts,
          updatedBy,
        };
        docs.set(id, { metadata: nextMeta, state: patch });
        fanPatch(id, patch);
        return newVersion;
      },

      subscribe(): Subscription {
        return makeSubscription(id);
      },
    };
  }

  return store;
}

// Type augmentation used internally so `dropDocument` can stash a
// pending terminal error on a closed subscription that hasn't been
// polled yet — the next `next()` call picks it up. Kept as a
// module-internal type so consumers see the plain `Subscription`
// surface.
interface SubscriptionWithPendingError extends Subscription {
  __pendingError?: unknown;
}

/**
 * Default id source. Mints a 32-hex-character UUID-like id using
 * `crypto.randomUUID()` when available (browser + Node 19+); falls
 * back to a Math.random()-shaped id otherwise. NOT
 * cryptographically strong on the fallback path — the fallback
 * exists so the store works in stripped-down environments (older
 * Node under jsdom, ancient browser embeds).
 */
function defaultUuidLike(): string {
  const c: { randomUUID?: () => string } | undefined =
    typeof globalThis === "object"
      ? (globalThis as { crypto?: { randomUUID?: () => string } }).crypto
      : undefined;
  if (c && typeof c.randomUUID === "function") return c.randomUUID();
  // Non-crypto fallback — 32 hex chars in xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx.
  const hex = (n: number) => Math.floor(Math.random() * 0x1_0000_0000).toString(16).padStart(8, "0").slice(0, n);
  return `${hex(8)}-${hex(4)}-${hex(4)}-${hex(4)}-${hex(8)}${hex(4)}`;
}
