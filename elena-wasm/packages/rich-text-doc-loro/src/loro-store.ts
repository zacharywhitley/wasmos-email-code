// @wasmos/rich-text-doc-loro — Loro-backed browser provider.
//
// Central design shape:
//
//   `createLoroCrdtDocumentStore(options?)` returns a
//   `RichTextDocStore` implementation whose per-document state is
//   backed by a `loro-crdt` `LoroDoc`. Documents live in an
//   in-memory `Map<DocumentId, LoroDoc>` inside a single store
//   instance; cross-tab peers converge via a shared
//   `BroadcastChannel`.
//
//   This is Vela's Phase-B "shape 1" (see docs/vela-rich-text-editor.md
//   §Phase B "Two provider shapes are viable") — the editor keeps
//   binding to `wasmos:rich-text-doc` unchanged; in collab mode the
//   provider is CRDT-backed instead of dataset-backed. The editor
//   (@vela/rich-text) is unaware which provider is underneath. The
//   sibling Rust crate `wasmos-rich-text-doc-crdt` ships the same
//   shape (1) on the Rust side, wrapping the same Loro library
//   through wasmos-crdt's `LoroProvider`.
//
//   Cross-node peer transport (WebRTC / WebTransport per D-010) is
//   a future landing. Same-origin cross-tab via BroadcastChannel is
//   what ships here; the fan-out surface is deliberately shaped so
//   a bridge to a real overlay is a matter of wrapping the channel
//   dispatch rather than replumbing the provider.
//
// Serialized-state / patch encoding:
//
//   The wasmos:rich-text-doc WIT interface declares
//   `serialized-state = list<u8>` as "canonical Lexical
//   SerializedEditorState JSON, UTF-8 encoded". The A2 editor's
//   `deserialize()` therefore expects Lexical JSON. This provider
//   MAINTAINS that contract by extracting the current Lexical JSON
//   from a well-known root container on the CRDT doc:
//
//     - `state-map: LoroMap` — key `"state"` holds the current
//       Lexical `SerializedEditorState` JSON string (LWW on the
//       map key).
//
//   `document.load()` returns those extracted UTF-8 JSON bytes.
//   Subscribers receive UTF-8 JSON bytes for every accepted patch.
//   The wire that ARRIVES at `apply-patch` sniffs-and-branches:
//
//     - Payload starts with `{` (ASCII 0x7B, JSON opening brace)
//       → treat as Lexical JSON; set the map key to the string.
//       This is the encoding the shipped A2 editor emits.
//     - Payload starts with `loro`-magic bytes
//       (`LORO_UPDATE_MAGIC` / `LORO_SNAPSHOT_MAGIC`) → treat as
//       Loro update / snapshot bytes; `doc.import(bytes)`.
//     - Anything else → `DocumentInvalidPatchError`.
//
//   The sniff is documented loudly so a caller wiring a raw Loro
//   update path (a future landing bridging cross-node peers) can
//   push bytes that skip the JSON extract.
//
// BroadcastChannel wire format:
//
//   Every message is `{ type: "update", docId, bytes }` where
//   `bytes` is the Loro update payload for the document. The
//   receiving side calls `doc.import(bytes)` on the matching
//   in-memory LoroDoc; the resulting state is extracted to
//   subscribers as Lexical JSON.
//
//   Presence is `{ type: "presence", peerId, displayName,
//   lastActive }`; recipients update their in-memory presence map
//   and notify subscribers. Presence is store-scoped, not
//   document-scoped (a peer is "present" for the whole
//   workspace); the Notion demo renders it per page but the same
//   presence set drives every page.
//
// Presence:
//
//   Presence lives at the STORE layer, not the editor. The
//   `store.presence()` helper returns a `LoroPresenceMirror` with
//   `get()` / `subscribe(listener) -> unsubscribe`; the Notion
//   demo derives a UI cell from it. Presence entries expire
//   after `presenceTimeoutMs` (default 15 seconds — same as
//   vela-chat's online window). A store instance heartbeats its
//   own presence every `presenceHeartbeatMs` (default 5 seconds).
//
// Peer identity:
//
//   Loro expects peer IDs as u64. Callers hand in a string
//   `peerId` (typically the current principal's id) which we
//   hash to a stable u64 via FNV-1a. Every LoroDoc opened in this
//   store is stamped with that peer id via `doc.setPeerId(...)`.
//   Presence uses the ORIGINAL string peerId so the display layer
//   can look it up in a userId → user map.

// Default `loro-crdt` entry: node (`nodejs/*`) via CJS in the
// vitest suite; bundler (`bundler/*`) in browser builds. Vite's
// bundler variant uses the ESM wasm proposal which vite dev refuses
// without vite-plugin-wasm — consumers building for the browser
// wire it up (see examples/vela-notion/vite.config.mjs). Vitest
// under happy-dom / node uses `nodejs/index.js` which reads the
// wasm via `fs.readFileSync` — works out of the box.
import {
    EphemeralStore as EphemeralStoreCtor,
    LoroDoc,
    type LoroMap as LoroMapT,
} from "loro-crdt";

import {
    createLoroEphemeralPresenceSync,
    type EphemeralPresence,
    type LoroEphemeralPresenceHandle,
} from "./ephemeral.js";

import {
    MAX_TITLE_BYTES as MAX_TITLE_BYTES_SHARED,
    toError,
    type Document,
    type RichTextDocStore,
    type Subscription,
} from "@wasmos/rich-text-doc";
import type {
    DocumentId,
    DocumentMetadata,
    Version,
} from "@wasmos/rich-text-doc";

/**
 * Magic prefix Loro's binary `export({mode: "update"})` output
 * begins with. The provider uses this to distinguish Loro update
 * bytes from JSON payloads at `apply-patch` sniff time. Kept as a
 * public export for callers wiring a raw Loro-bytes source that
 * want to assert the format up-front.
 *
 * Loro's actual leading bytes are the `LORO` ASCII sequence
 * (four bytes: 0x4c 0x4f 0x52 0x4f) followed by a version marker.
 */
export const LORO_UPDATE_MAGIC = new Uint8Array([0x4c, 0x4f, 0x52, 0x4f]);

/**
 * Same magic as `LORO_UPDATE_MAGIC` — Loro currently uses the same
 * `LORO` prefix for both snapshot and update payloads at the byte
 * boundary. Kept as a distinct name so a caller wiring a snapshot-
 * only import path reads self-documenting code.
 */
export const LORO_SNAPSHOT_MAGIC = LORO_UPDATE_MAGIC;

/**
 * Result of `detectPayloadKind(bytes)`. `"json"` means the payload
 * looks like a JSON object (ASCII `{`); `"loro"` means Loro-magic
 * matched; `"unknown"` means neither.
 */
export type PayloadKind = "json" | "loro" | "unknown";

/**
 * Sniff-and-branch shape helper the store uses at `apply-patch`
 * time. Public so callers building a wire-format assertion (a
 * transport layer that only accepts one shape) can gate on it.
 */
export function detectPayloadKind(bytes: Uint8Array): PayloadKind {
    if (bytes.length === 0) return "unknown";
    // JSON: ASCII `{` (0x7B) or a leading whitespace before `{`.
    // Skip leading whitespace defensively.
    let i = 0;
    while (i < bytes.length && (bytes[i] === 0x20 || bytes[i] === 0x09 || bytes[i] === 0x0a || bytes[i] === 0x0d)) i++;
    if (i < bytes.length && bytes[i] === 0x7b) return "json";
    // Loro magic — `LORO` (0x4c 0x4f 0x52 0x4f) at position 0.
    if (
        bytes.length >= 4 &&
        bytes[0] === 0x4c &&
        bytes[1] === 0x4f &&
        bytes[2] === 0x52 &&
        bytes[3] === 0x4f
    ) {
        return "loro";
    }
    return "unknown";
}

/**
 * Options for `createLoroCrdtDocumentStore`.
 */
export interface LoroCrdtDocumentStoreOptions {
    /**
     * BroadcastChannel name for cross-tab peer transport. Defaults
     * to `"wasmos-rich-text-doc-loro-sync"`. Pass a workspace-scoped
     * name (e.g. `"wasmos-notion:engineering-team"`) so tabs from
     * separate workspaces don't cross-talk.
     */
    channelName?: string;
    /**
     * Injected BroadcastChannel-like transport. Tests supply a
     * paired mock so a single process can simulate two tabs. If
     * omitted and a global `BroadcastChannel` is available, one is
     * constructed with `channelName`. If neither is available, the
     * store is single-tab (`apply-patch` still works, subscribers
     * still fire, cross-tab convergence is disabled).
     */
    channel?: BroadcastChannelLike | null;
    /**
     * The string peer id for this store instance. Typically the
     * current principal's user id. Defaults to a fresh v4-UUID-like
     * id per call. The store hashes this to a u64 for
     * `LoroDoc.setPeerId(...)` via FNV-1a; the ORIGINAL string is
     * retained for presence lookups.
     */
    peerId?: string;
    /**
     * Display name for the presence entry. Defaults to `peerId`.
     */
    displayName?: string;
    /**
     * Presence heartbeat interval in ms. Defaults to 5000. Set to
     * `0` to disable heartbeats (a caller managing presence
     * explicitly via `store.presence().touch()` should turn this
     * off).
     */
    presenceHeartbeatMs?: number;
    /**
     * Presence entry timeout in ms. Entries whose `lastActive` is
     * older than `now - presenceTimeoutMs` are pruned on every
     * `presence.get()` / broadcast. Defaults to 15000.
     */
    presenceTimeoutMs?: number;
    /**
     * Pin the epoch-millis clock to a caller-supplied source. Used
     * by tests to make timestamp assertions deterministic (default
     * reads `Date.now()`).
     */
    now?: () => number;
    /**
     * Override the id generator. Default mints a fresh v4-UUID-like
     * id per call. Tests inject a sequential counter so ids are
     * predictable.
     */
    nextId?: () => string;
    /**
     * The principal id recorded on every accepted write. Defaults
     * to the store's own `peerId`.
     */
    updatedBy?: string;
    /**
     * Opt in to Loro `EphemeralStore`-backed cursor + selection
     * presence per document. When `true`, each `store.document(id)`
     * handle exposes `updateEphemeral` / `subscribeEphemeral` and
     * the store fan-outs ephemeral bytes on the same channel used
     * for doc updates (with `type: "ephemeral"`). Defaults to
     * `false` so existing consumers of this store don't pay for the
     * extra `EphemeralStore` construction cost.
     *
     * Ephemeral state is NOT persisted with the doc — it's live-only.
     * A peer that closes its tab falls off remote peers' presence
     * lists within `ephemeralTtlMs`.
     */
    enableEphemeral?: boolean;
    /**
     * Ephemeral state TTL in ms. Entries whose `lastActive` is
     * older are pruned. Defaults to 15000. Ignored when
     * `enableEphemeral` is `false`.
     */
    ephemeralTtlMs?: number;
    /**
     * Debounce interval for `updateEphemeral` calls. Defaults to
     * 100ms. Callers wiring per-keystroke selection events should
     * keep this at the default (or higher) to avoid flooding the
     * channel. Ignored when `enableEphemeral` is `false`.
     */
    ephemeralDebounceMs?: number;
}

/**
 * A single presence entry. `lastActive` is epoch-millis.
 */
export interface LoroPresenceEntry {
    peerId: string;
    displayName: string;
    lastActive: number;
}

/**
 * The presence-mirror surface a store exposes via `store.presence()`.
 * Callers derive UI cells / DOM chrome from it. `get()` snapshots
 * the current active peers (own peer included; the demo can filter);
 * `subscribe(listener)` fires on every presence change until the
 * returned unsubscribe function is invoked.
 */
export interface LoroPresenceMirror {
    /** Snapshot the current active peers. Filters out entries
     * whose `lastActive` is older than `now - presenceTimeoutMs`. */
    get(): LoroPresenceEntry[];
    /** Subscribe to presence changes. Returns an unsubscribe fn. */
    subscribe(listener: () => void): () => void;
    /** Touch this store's own presence — bumps `lastActive` to now
     * and broadcasts. Useful when a caller wants to fire a heartbeat
     * outside the normal interval (e.g. on user input focus). */
    touch(): void;
    /** Update this store's display name in-place. Broadcasts. */
    setDisplayName(displayName: string): void;
}

/**
 * The extended store surface — a `RichTextDocStore` plus
 * `presence()`, ephemeral hooks, and `dispose()`.
 *
 * `document(id)` is upcast to `LoroDocument` — a superset of the
 * standard `Document` gaining `updateEphemeral` /
 * `subscribeEphemeral` when `enableEphemeral` is `true`. Consumers
 * that don't opt in ignore those methods (they are no-op stubs in
 * that mode so existing callers stay compile-clean).
 */
export interface LoroCrdtDocumentStore extends RichTextDocStore {
    /** The peer-id (string) this store advertises. */
    readonly peerId: string;
    /** Presence-mirror. Shared across every open document. */
    presence(): LoroPresenceMirror;
    /** Widened document handle surface — see `LoroDocument`. */
    document(id: DocumentId): LoroDocument;
    /** Tear down every listener + interval + channel. Idempotent. */
    dispose(): void;
}

/**
 * The widened document handle. `updateEphemeral` /
 * `subscribeEphemeral` are always present; when the parent store
 * was constructed with `enableEphemeral: false` (the default),
 * `updateEphemeral` is a no-op and `subscribeEphemeral` fires once
 * with an empty peer set and never fires again.
 *
 * Callers gate on `store.hasEphemeral()` (or just always call —
 * the no-op behaviour is safe).
 */
export interface LoroDocument extends Document {
    /**
     * Merge `local` into this peer's ephemeral entry for this
     * document. Debounced by `ephemeralDebounceMs` (default 100ms).
     * A store constructed without `enableEphemeral: true` no-ops.
     */
    updateEphemeral(local: Partial<EphemeralPresence>): void;
    /**
     * Subscribe to the current ephemeral peer set (own peer included).
     * Fires immediately with the current snapshot; fires again on
     * every observed change (remote update, TTL prune). Returns an
     * unsubscribe fn.
     */
    subscribeEphemeral(
        fn: (peers: EphemeralPresence[]) => void,
    ): () => void;
}

/** Structural type — only the surface the store uses. */
export interface BroadcastChannelLike {
    postMessage(data: unknown): void;
    close(): void;
    onmessage: ((ev: { data: unknown }) => void) | null;
}

// ---------------------------------------------------------------------------
// Store — implementation.
// ---------------------------------------------------------------------------

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8");

/** Well-known root map container name on each LoroDoc. */
const STATE_MAP_NAME = "state";
/** Key inside the state map holding the current Lexical JSON. */
const STATE_KEY = "lexical-json";

/**
 * Wire message shape for BroadcastChannel. `update` carries a Loro
 * update (or snapshot) for a specific document. `presence` carries
 * a peer's presence entry. `presence-request` prompts every peer
 * to re-broadcast their entry (used on store construction so a new
 * tab immediately discovers everyone else).
 *
 * Kept unexported — the wire is an internal contract between store
 * instances speaking the same channel name.
 */
interface UpdateMessage {
    type: "update";
    docId: DocumentId;
    bytes: Uint8Array | number[];
    /** Sender's string peer id — receivers use this for a self-echo
     * filter (a receiver dropping a message that originated in its
     * own peer is unnecessary since Loro handles causal ordering
     * cleanly, but it saves a redundant import + fan-out cycle). */
    from: string;
}

interface PresenceMessage {
    type: "presence";
    peerId: string;
    displayName: string;
    lastActive: number;
}

interface PresenceRequestMessage {
    type: "presence-request";
}

interface DocumentSnapshotMessage {
    type: "snapshot-request";
    docId: DocumentId;
    from: string;
}

interface DocumentSnapshotReplyMessage {
    type: "snapshot-reply";
    docId: DocumentId;
    from: string;
    /** Full snapshot bytes for the requested document. */
    bytes: Uint8Array | number[];
}

/**
 * Ephemeral update from a peer — Loro `EphemeralStore.encodeAll()`
 * / `subscribeLocalUpdates` bytes carrying that peer's cursor +
 * selection + presence state for a specific document.
 */
interface EphemeralUpdateMessage {
    type: "ephemeral";
    docId: DocumentId;
    /** Sender's string peer id — receivers drop self-echoes. */
    from: string;
    bytes: Uint8Array | number[];
}

/**
 * A brand-new peer asks any live peer to broadcast their current
 * ephemeral entry so the new peer's presence map is populated
 * before its first `subscribeEphemeral` fires.
 */
interface EphemeralRequestMessage {
    type: "ephemeral-request";
    docId: DocumentId;
    from: string;
}

type Message =
    | UpdateMessage
    | PresenceMessage
    | PresenceRequestMessage
    | DocumentSnapshotMessage
    | DocumentSnapshotReplyMessage
    | EphemeralUpdateMessage
    | EphemeralRequestMessage;

/** Metadata mirror the store keeps beside every LoroDoc. */
interface DocEntry {
    metadata: DocumentMetadata;
    doc: LoroDoc;
    stateMap: LoroMapT;
    /** Unsubscribe fn returned by `subscribeLocalUpdates`. */
    unsubscribeLocal: () => void;
    /** Every open subscription for this document. */
    subscriptions: Set<InternalSubscription>;
    /** Whether we have BROADCAST at least one update for this doc
     * (used to decide whether to ship a full snapshot on the FIRST
     * write — Loro's per-peer state-vector reconciliation handles
     * ongoing convergence, but a fresh document needs to publish
     * its baseline to every peer). */
    hasBroadcastBaseline: boolean;
    /** Lazy per-doc ephemeral presence handle. Only present when
     * the parent store was constructed with `enableEphemeral: true`
     * AND `document.updateEphemeral` / `subscribeEphemeral` was
     * called at least once for this document. */
    ephemeral: LoroEphemeralPresenceHandle | null;
}

interface InternalSubscription {
    // ordered queue of buffered patches
    queue: Uint8Array[];
    waiter: {
        resolve: (v: Uint8Array) => void;
        reject: (e: unknown) => void;
    } | null;
    closed: boolean;
    pendingError: unknown;
}

/**
 * Create a Loro-backed `RichTextDocStore`. See the module header
 * for the design commentary.
 */
export function createLoroCrdtDocumentStore(
    options: LoroCrdtDocumentStoreOptions = {},
): LoroCrdtDocumentStore {
    const now = options.now ?? (() => Date.now());
    const nextId = options.nextId ?? defaultUuidLike;
    const peerId = options.peerId ?? defaultUuidLike();
    const displayNameInitial = options.displayName ?? peerId;
    const updatedBy = options.updatedBy ?? peerId;
    const channelName = options.channelName ?? "wasmos-rich-text-doc-loro-sync";
    const presenceHeartbeatMs = options.presenceHeartbeatMs ?? 5000;
    const presenceTimeoutMs = options.presenceTimeoutMs ?? 15000;

    const peerIdU64 = hashStringToU64(peerId);
    const docs = new Map<DocumentId, DocEntry>();
    const presenceMap = new Map<string, LoroPresenceEntry>();
    const presenceListeners = new Set<() => void>();
    let currentDisplayName = displayNameInitial;
    let disposed = false;
    let heartbeatTimer: ReturnType<typeof setInterval> | null = null;

    const enableEphemeral = options.enableEphemeral === true;
    const ephemeralTtlMs = options.ephemeralTtlMs ?? 15_000;
    const ephemeralDebounceMs = options.ephemeralDebounceMs ?? 100;

    // ------------------------------------------------------------
    // Presence — seed BEFORE the channel setup so the initial
    // `broadcastOwnPresence()` on join has our entry to ship.
    // ------------------------------------------------------------
    presenceMap.set(peerId, {
        peerId,
        displayName: currentDisplayName,
        lastActive: now(),
    });

    // ------------------------------------------------------------
    // Transport
    // ------------------------------------------------------------
    const channel = resolveChannel(options.channel, channelName);
    if (channel) {
        channel.onmessage = (ev) => {
            if (disposed) return;
            const msg = ev.data as Message | undefined;
            if (!msg || typeof msg !== "object") return;
            switch (msg.type) {
                case "update":
                    handleIncomingUpdate(msg);
                    break;
                case "presence":
                    handleIncomingPresence(msg);
                    break;
                case "presence-request":
                    // A peer just joined — publish our own presence.
                    broadcastOwnPresence();
                    break;
                case "snapshot-request":
                    handleSnapshotRequest(msg);
                    break;
                case "snapshot-reply":
                    handleSnapshotReply(msg);
                    break;
                case "ephemeral":
                    handleIncomingEphemeral(msg);
                    break;
                case "ephemeral-request":
                    handleEphemeralRequest(msg);
                    break;
            }
        };
        // Announce ourselves so already-live peers reply with their
        // presence — a new tab immediately sees the existing set.
        postMessage({ type: "presence-request" });
        broadcastOwnPresence();
    }

    if (presenceHeartbeatMs > 0 && typeof setInterval === "function") {
        heartbeatTimer = setInterval(() => {
            if (disposed) return;
            touchOwnPresence();
        }, presenceHeartbeatMs);
    }

    function touchOwnPresence(): void {
        const entry: LoroPresenceEntry = {
            peerId,
            displayName: currentDisplayName,
            lastActive: now(),
        };
        presenceMap.set(peerId, entry);
        pruneStalePresence();
        notifyPresence();
        broadcastOwnPresence();
    }

    function broadcastOwnPresence(): void {
        if (!channel) return;
        const own = presenceMap.get(peerId);
        if (!own) return;
        postMessage({
            type: "presence",
            peerId: own.peerId,
            displayName: own.displayName,
            lastActive: own.lastActive,
        });
    }

    function handleIncomingPresence(msg: PresenceMessage): void {
        if (msg.peerId === peerId) return; // don't listen to our own echo
        presenceMap.set(msg.peerId, {
            peerId: msg.peerId,
            displayName: msg.displayName,
            lastActive: msg.lastActive,
        });
        pruneStalePresence();
        notifyPresence();
    }

    function pruneStalePresence(): void {
        if (presenceTimeoutMs <= 0) return;
        const threshold = now() - presenceTimeoutMs;
        for (const [id, entry] of presenceMap.entries()) {
            if (entry.lastActive < threshold) presenceMap.delete(id);
        }
    }

    function notifyPresence(): void {
        // Snapshot the listener set before firing so a listener that
        // unsubscribes during dispatch doesn't perturb the iteration.
        const listeners = [...presenceListeners];
        for (const l of listeners) {
            try {
                l();
            } catch (err) {
                // eslint-disable-next-line no-console
                console.error("[rich-text-doc-loro] presence listener threw", err);
            }
        }
    }

    const presenceMirror: LoroPresenceMirror = {
        get(): LoroPresenceEntry[] {
            pruneStalePresence();
            return [...presenceMap.values()].sort((a, b) =>
                a.peerId < b.peerId ? -1 : a.peerId > b.peerId ? 1 : 0,
            );
        },
        subscribe(listener: () => void): () => void {
            presenceListeners.add(listener);
            return () => presenceListeners.delete(listener);
        },
        touch(): void {
            touchOwnPresence();
        },
        setDisplayName(displayName: string): void {
            currentDisplayName = displayName;
            touchOwnPresence();
        },
    };

    // ------------------------------------------------------------
    // Document lifecycle
    // ------------------------------------------------------------
    function openDoc(id: DocumentId, metadata: DocumentMetadata): DocEntry {
        const doc = new LoroDoc();
        doc.setPeerId(peerIdU64);
        const stateMap = doc.getMap(STATE_MAP_NAME);
        const entry: DocEntry = {
            metadata,
            doc,
            stateMap,
            subscriptions: new Set(),
            unsubscribeLocal: () => {},
            hasBroadcastBaseline: false,
            ephemeral: null,
        };
        entry.unsubscribeLocal = doc.subscribeLocalUpdates((bytes: Uint8Array) => {
            if (disposed) return;
            postMessage({
                type: "update",
                docId: id,
                bytes: Array.from(bytes),
                from: peerId,
            });
            entry.hasBroadcastBaseline = true;
        });
        return entry;
    }

    function handleIncomingUpdate(msg: UpdateMessage): void {
        // Two conditions where we DON'T have a local doc for this id:
        //   1. Doc was created remotely and we haven't listed yet.
        //   2. Doc was deleted locally.
        // For both, open an empty doc + track metadata; the remote
        // update will populate it.
        let entry = docs.get(msg.docId);
        if (!entry) {
            const ts = BigInt(Math.floor(now()));
            const metadata: DocumentMetadata = {
                id: msg.docId,
                title: `(remote) ${msg.docId}`,
                version: 0n,
                createdAtMs: ts,
                updatedAtMs: ts,
                updatedBy: msg.from,
            };
            entry = openDoc(msg.docId, metadata);
            docs.set(msg.docId, entry);
        }
        const bytes = toUint8Array(msg.bytes);
        try {
            entry.doc.import(bytes);
        } catch (err) {
            // eslint-disable-next-line no-console
            console.warn("[rich-text-doc-loro] failed to import remote update", err);
            return;
        }
        const stateBytes = extractStateBytes(entry);
        bumpMetadata(entry, msg.from);
        if (stateBytes) fanPatch(entry, stateBytes);
        // Touch presence: a remote update means we're actively
        // engaged in this workspace.
        touchOwnPresence();
    }

    function ensureEphemeralHandle(entry: DocEntry): LoroEphemeralPresenceHandle {
        if (entry.ephemeral) return entry.ephemeral;
        const docId = entry.metadata.id;
        entry.ephemeral = createLoroEphemeralPresenceSync({
            peerId,
            displayName: currentDisplayName,
            ttlMs: ephemeralTtlMs,
            debounceMs: ephemeralDebounceMs,
            now,
            ephemeralStoreCtor: EphemeralStoreCtor,
            // Bridge to the channel: local ephemeral bytes fan
            // through as `type:"ephemeral"` messages tagged with
            // this document's id + our peerId (for self-echo drop).
            send: channel
                ? (bytes: Uint8Array) => {
                      postMessage({
                          type: "ephemeral",
                          docId,
                          from: peerId,
                          bytes: Array.from(bytes),
                      });
                  }
                : undefined,
        });
        // Kick a request so any live peer holding a handle for
        // this doc broadcasts its current ephemeral entry — the
        // new handle's presence list populates before its first
        // subscribeEphemeral fires.
        if (channel) {
            postMessage({
                type: "ephemeral-request",
                docId,
                from: peerId,
            });
        }
        return entry.ephemeral;
    }

    function handleIncomingEphemeral(msg: EphemeralUpdateMessage): void {
        if (msg.from === peerId) return; // drop self-echo
        const entry = docs.get(msg.docId);
        if (!entry || !entry.ephemeral) {
            // Nobody's listening on this side yet — drop. The
            // sender's next update (or an ephemeral-request from
            // our first `ensureEphemeralHandle` call) will refill.
            return;
        }
        const bytes = toUint8Array(msg.bytes);
        entry.ephemeral.applyRemote(bytes);
    }

    function handleEphemeralRequest(msg: EphemeralRequestMessage): void {
        if (msg.from === peerId) return;
        const entry = docs.get(msg.docId);
        if (!entry || !entry.ephemeral) return;
        // Re-broadcast our current entry by nudging the handle:
        // `flush()` forces any pending debounce; if nothing's
        // pending, we still push a fresh `updateEphemeral({})` to
        // re-encode our current state.
        entry.ephemeral.updateEphemeral({});
        entry.ephemeral.flush();
    }

    function handleSnapshotRequest(msg: DocumentSnapshotMessage): void {
        const entry = docs.get(msg.docId);
        if (!entry) return;
        try {
            const snapshot = entry.doc.export({ mode: "snapshot" });
            postMessage({
                type: "snapshot-reply",
                docId: msg.docId,
                from: peerId,
                bytes: Array.from(snapshot),
            });
        } catch (err) {
            // eslint-disable-next-line no-console
            console.warn("[rich-text-doc-loro] snapshot export failed", err);
        }
    }

    function handleSnapshotReply(msg: DocumentSnapshotReplyMessage): void {
        const entry = docs.get(msg.docId);
        if (!entry) return;
        try {
            entry.doc.import(toUint8Array(msg.bytes));
        } catch (err) {
            // eslint-disable-next-line no-console
            console.warn(
                "[rich-text-doc-loro] failed to import snapshot reply",
                err,
            );
            return;
        }
        const stateBytes = extractStateBytes(entry);
        bumpMetadata(entry, msg.from);
        if (stateBytes) fanPatch(entry, stateBytes);
    }

    // ------------------------------------------------------------
    // Metadata + fan-out
    // ------------------------------------------------------------
    function bumpMetadata(entry: DocEntry, by: string): void {
        entry.metadata = {
            id: entry.metadata.id,
            title: entry.metadata.title,
            version: entry.metadata.version + 1n,
            createdAtMs: entry.metadata.createdAtMs,
            updatedAtMs: BigInt(Math.floor(now())),
            updatedBy: by,
        };
    }

    function fanPatch(entry: DocEntry, bytes: Uint8Array): void {
        for (const sub of entry.subscriptions) {
            if (sub.closed) continue;
            const copy = bytes.slice();
            if (sub.waiter) {
                const w = sub.waiter;
                sub.waiter = null;
                w.resolve(copy);
            } else {
                sub.queue.push(copy);
            }
        }
    }

    function extractStateBytes(entry: DocEntry): Uint8Array | null {
        const raw = entry.stateMap.get(STATE_KEY);
        if (typeof raw !== "string") return null;
        return encoder.encode(raw);
    }

    function setStateFromJson(entry: DocEntry, json: string): void {
        entry.stateMap.set(STATE_KEY, json);
        entry.doc.commit();
    }

    // ------------------------------------------------------------
    // Subscription surface
    // ------------------------------------------------------------
    function makeSubscription(entry: DocEntry): Subscription {
        const inner: InternalSubscription = {
            queue: [],
            waiter: null,
            closed: false,
            pendingError: undefined,
        };
        entry.subscriptions.add(inner);
        const sub: Subscription = {
            next(): Promise<Uint8Array> {
                if (inner.closed) {
                    const err = inner.pendingError ??
                        toError({ tag: "internal", val: "subscription closed" });
                    inner.pendingError = undefined;
                    return Promise.reject(err);
                }
                if (inner.queue.length > 0) {
                    return Promise.resolve(inner.queue.shift()!);
                }
                return new Promise<Uint8Array>((resolve, reject) => {
                    inner.waiter = { resolve, reject };
                });
            },
            close(): void {
                if (inner.closed) return;
                inner.closed = true;
                if (inner.waiter) {
                    const w = inner.waiter;
                    inner.waiter = null;
                    w.reject(
                        toError({ tag: "internal", val: "subscription closed" }),
                    );
                }
                inner.queue.length = 0;
                entry.subscriptions.delete(inner);
            },
            async [Symbol.asyncDispose]() {
                this.close();
            },
        };
        return sub;
    }

    function dropDocument(id: DocumentId, entry: DocEntry): void {
        entry.unsubscribeLocal();
        if (entry.ephemeral) {
            try {
                entry.ephemeral.dispose();
            } catch {
                // ignore
            }
            entry.ephemeral = null;
        }
        const err = toError({ tag: "not-found", val: id });
        for (const sub of entry.subscriptions) {
            if (sub.closed) continue;
            sub.closed = true;
            if (sub.waiter) {
                const w = sub.waiter;
                sub.waiter = null;
                w.reject(err);
            } else {
                sub.pendingError = err;
            }
        }
        entry.subscriptions.clear();
    }

    // ------------------------------------------------------------
    // Public store surface
    // ------------------------------------------------------------
    function requireEntry(id: DocumentId): DocEntry {
        const e = docs.get(id);
        if (!e) throw toError({ tag: "not-found", val: id });
        return e;
    }

    /**
     * Lazy-open an entry for an id that was created on a peer. The
     * caller is a document verb (`load` / `subscribe` / `applyPatch`
     * / `getMetadata`) that references a document this store hasn't
     * created locally yet. We open an empty LoroDoc and issue a
     * snapshot-request across the channel; peers holding the doc
     * reply with the current snapshot. If no channel is available
     * (single-tab store) this returns `null` and the caller falls
     * back to `not-found`.
     */
    function ensureEntry(id: DocumentId): DocEntry | null {
        let entry = docs.get(id);
        if (entry) return entry;
        if (!channel) return null;
        const ts = BigInt(Math.floor(now()));
        const metadata: DocumentMetadata = {
            id,
            title: `(remote) ${id}`,
            version: 0n,
            createdAtMs: ts,
            updatedAtMs: ts,
            updatedBy,
        };
        entry = openDoc(id, metadata);
        docs.set(id, entry);
        postMessage({ type: "snapshot-request", docId: id, from: peerId });
        return entry;
    }

    function postMessage(m: Message): void {
        if (!channel) return;
        try {
            channel.postMessage(m);
        } catch (err) {
            // eslint-disable-next-line no-console
            console.warn("[rich-text-doc-loro] postMessage failed", err);
        }
    }

    const store: LoroCrdtDocumentStore = {
        peerId,

        async listDocuments(): Promise<DocumentMetadata[]> {
            const out = [...docs.values()].map((d) => d.metadata);
            out.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
            return out;
        },

        async createDocument(title: string): Promise<DocumentMetadata> {
            validateTitle(title);
            const id = nextId();
            const ts = BigInt(Math.floor(now()));
            const metadata: DocumentMetadata = {
                id,
                title,
                version: 0n,
                createdAtMs: ts,
                updatedAtMs: ts,
                updatedBy,
            };
            const entry = openDoc(id, metadata);
            docs.set(id, entry);
            return metadata;
        },

        async deleteDocument(id: DocumentId): Promise<void> {
            const entry = docs.get(id);
            if (!entry) throw toError({ tag: "not-found", val: id });
            docs.delete(id);
            dropDocument(id, entry);
        },

        document(id: DocumentId): LoroDocument {
            return buildDocumentHandle(id);
        },

        presence(): LoroPresenceMirror {
            return presenceMirror;
        },

        dispose(): void {
            if (disposed) return;
            disposed = true;
            if (heartbeatTimer) {
                clearInterval(heartbeatTimer);
                heartbeatTimer = null;
            }
            for (const [id, entry] of docs) {
                dropDocument(id, entry);
            }
            docs.clear();
            presenceListeners.clear();
            if (channel) {
                channel.onmessage = null;
                try {
                    channel.close();
                } catch {
                    // ignore — happy-dom's BC.close() is a no-op
                }
            }
        },
    };

    function buildDocumentHandle(id: DocumentId): LoroDocument {
        return {
            id,

            updateEphemeral(local: Partial<EphemeralPresence>): void {
                if (!enableEphemeral) return; // no-op when disabled
                const entry = ensureEntry(id) ?? docs.get(id);
                if (!entry) return; // no such doc + no channel to fetch it
                const ephem = ensureEphemeralHandle(entry);
                ephem.updateEphemeral(local);
            },

            subscribeEphemeral(
                fn: (peers: EphemeralPresence[]) => void,
            ): () => void {
                if (!enableEphemeral) {
                    // No-op mode: fire once with an empty peer set
                    // so callers don't need a separate "is ephemeral
                    // enabled?" gate for first-paint rendering.
                    try {
                        fn([]);
                    } catch {
                        // ignore
                    }
                    return () => {};
                }
                const entry = ensureEntry(id) ?? docs.get(id);
                if (!entry) {
                    // No such doc + no channel to fetch it — fire
                    // once with empty and unsubscribe is a no-op.
                    try {
                        fn([]);
                    } catch {
                        // ignore
                    }
                    return () => {};
                }
                const ephem = ensureEphemeralHandle(entry);
                return ephem.subscribeEphemeral(fn);
            },

            async getMetadata(): Promise<DocumentMetadata> {
                const entry = ensureEntry(id) ?? requireEntry(id);
                return entry.metadata;
            },

            async load(): Promise<Uint8Array> {
                const entry = ensureEntry(id) ?? requireEntry(id);
                const bytes = extractStateBytes(entry);
                return bytes ?? new Uint8Array();
            },

            async applyPatch(
                patchIn: Uint8Array | number[],
                expectedVersion?: Version,
            ): Promise<Version> {
                const entry = ensureEntry(id) ?? requireEntry(id);
                const patch = toUint8Array(patchIn);
                if (patch.length === 0) {
                    throw toError({
                        tag: "invalid-patch",
                        val: "patch bytes are empty",
                    });
                }
                if (
                    expectedVersion !== undefined &&
                    entry.metadata.version !== expectedVersion
                ) {
                    throw toError({ tag: "conflict", val: id });
                }
                const kind = detectPayloadKind(patch);
                if (kind === "json") {
                    const json = decoder.decode(patch);
                    setStateFromJson(entry, json);
                    // subscribeLocalUpdates fires synchronously
                    // during `commit()`; the update is already
                    // broadcast.
                    bumpMetadata(entry, updatedBy);
                    fanPatch(entry, patch.slice());
                    touchOwnPresence();
                    return entry.metadata.version;
                }
                if (kind === "loro") {
                    entry.doc.import(patch);
                    const stateBytes = extractStateBytes(entry);
                    bumpMetadata(entry, updatedBy);
                    if (stateBytes) fanPatch(entry, stateBytes);
                    touchOwnPresence();
                    return entry.metadata.version;
                }
                throw toError({
                    tag: "invalid-patch",
                    val:
                        "payload bytes are neither Lexical JSON (leading `{`) nor Loro-magic (leading `LORO`)",
                });
            },

            subscribe(): Subscription {
                const entry = ensureEntry(id) ?? requireEntry(id);
                return makeSubscription(entry);
            },
        };
    }

    return store;
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function validateTitle(title: string): void {
    if (title.length === 0) {
        throw toError({ tag: "invalid-title", val: "empty title" });
    }
    const byteLen = new TextEncoder().encode(title).length;
    if (byteLen > MAX_TITLE_BYTES_SHARED) {
        throw toError({
            tag: "invalid-title",
            val: `title exceeds ${MAX_TITLE_BYTES_SHARED}-byte limit: ${byteLen} bytes`,
        });
    }
}

function toUint8Array(bytes: Uint8Array | number[]): Uint8Array {
    if (bytes instanceof Uint8Array) return bytes.slice();
    return Uint8Array.from(bytes);
}

/**
 * FNV-1a hash of a string to a 64-bit BigInt. Used to derive a
 * stable u64 peer id from a caller-supplied string peer id. NOT
 * cryptographically strong — the Loro peer-id contract just needs
 * uniqueness within a session; a hashed workspace-scoped string
 * satisfies that.
 */
function hashStringToU64(s: string): bigint {
    // FNV-1a 64-bit
    const OFFSET = 0xcbf29ce484222325n;
    const PRIME = 0x100000001b3n;
    const MASK = 0xffffffffffffffffn;
    let hash = OFFSET;
    const bytes = new TextEncoder().encode(s);
    for (const b of bytes) {
        hash = (hash ^ BigInt(b)) & MASK;
        hash = (hash * PRIME) & MASK;
    }
    return hash;
}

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

function resolveChannel(
    explicit: BroadcastChannelLike | null | undefined,
    channelName: string,
): BroadcastChannelLike | null {
    if (explicit === null) return null;
    if (explicit) return explicit;
    const BC: (new (name: string) => BroadcastChannelLike) | undefined =
        typeof globalThis === "object"
            ? (globalThis as {
                  BroadcastChannel?: new (name: string) => BroadcastChannelLike;
              }).BroadcastChannel
            : undefined;
    if (!BC) return null;
    try {
        return new BC(channelName);
    } catch {
        return null;
    }
}
