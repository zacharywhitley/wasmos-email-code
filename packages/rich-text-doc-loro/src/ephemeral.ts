// @wasmos/rich-text-doc-loro — ephemeral presence.
//
// This module layers editor-cursor + selection presence onto the
// store shipped by `./loro-store.ts` via Loro's `EphemeralStore`
// (docs: https://loro.dev/docs/tutorial/ephemeral). Ephemeral state
// is the correct primitive for cursors + selections + typing hints:
//
//   - it is NOT persisted with the doc — it's live-only, per-session;
//   - it is fanned to peers via the same transport as document
//     updates (in this landing, a shared BroadcastChannel);
//   - it has a per-key TTL — a peer that closed its tab is
//     automatically pruned from the visible peer set within the
//     `ttlMs` window.
//
// The wrapper here is transport-AGNOSTIC. It emits local bytes via
// the caller-supplied `send(bytes)` callback and accepts remote
// bytes via the returned `applyRemote(bytes)` method. The doc store
// owns the actual channel dispatch — it composes a single onmessage
// router that fans `type: "ephemeral"` messages (keyed by docId)
// into the matching handle's `applyRemote`.
//
// One `EphemeralStore` handle lives PER DOCUMENT — alice's cursor
// on page A shouldn't render on bob's page B. The doc store lazily
// creates a handle the first time a document opts in (via
// `document.subscribeEphemeral(...)` or `document.updateEphemeral(...)`)
// on a store constructed with `enableEphemeral: true`.
//
// Debounce lives at the WRAPPER layer (100ms). A caller wiring
// selection-change events straight from Lexical's
// SELECTION_CHANGE_COMMAND will emit dozens of events per keystroke;
// coalescing them onto a 100ms trailing edge keeps the channel
// quiet without perceptibly delaying the UI.
//
// Deterministic peer colors:
//
//   The wrapper hashes the peerId into a bucket of 8 pre-registered
//   colors (`PEER_COLOR_PALETTE`). Same peerId → same color across
//   sessions. This is a demo-shaped choice — a production surface
//   would let the caller override via a `colorFor(peerId)` callback,
//   but the demo cares that alice-in-tab-1 and alice-in-tab-2 render
//   the same shade. The eight colors were picked from a palette that
//   stays legible on both dark and light backgrounds; see the
//   README's cursor-presence section for the swatch.

import type { EphemeralStore, EphemeralStoreEvent, Value } from "loro-crdt";

/**
 * A position within a document: block index (0-based within
 * `root.children`) plus a character offset within that block's
 * concatenated text.
 *
 * We use block INDEX rather than Lexical NodeKey because NodeKey is
 * a per-session monotonic counter — alice's paragraph is `"3"` in
 * her editor but `"7"` in bob's editor. Block index converges via
 * the CRDT (both peers see the same `root.children` array) and lets
 * a DOM overlay resolve the target element by index into the
 * editor's block list.
 */
export interface EphemeralPosition {
    /** 0-based index into `root.children` of the block. */
    blockIndex: number;
    /** Character offset within the block's concatenated text. */
    offset: number;
}

/**
 * Full ephemeral state for a single peer. `cursor` + `selection`
 * are both optional so a peer can advertise (a) presence only, (b)
 * cursor + no selection, (c) both, or (d) — when neither is set —
 * simply "I am present". The demo consumer reads the shape into a
 * DOM overlay.
 */
export interface EphemeralPresence {
    peerId: string;
    displayName?: string;
    cursor: EphemeralPosition | null;
    /** Selection range. `anchor === focus` collapses to `null` in
     * practice, but callers may keep a zero-width range if they
     * want to signal "selection is present but empty". */
    selection: {
        anchor: EphemeralPosition;
        focus: EphemeralPosition;
    } | null;
    color: string;
    /** Epoch-ms of the last time this peer touched its ephemeral
     * entry. Used for TTL pruning. */
    lastActive: number;
}

/**
 * The 8-color palette a peerId hashes into. Picked to stay legible
 * on dark AND light backgrounds — mid-saturation, mid-brightness.
 * Order matters (indexing into it is stable), so appending is
 * fine but reordering would perturb existing peers' colors.
 */
export const PEER_COLOR_PALETTE: readonly string[] = Object.freeze([
    "#ff8a80", // soft red
    "#ffb74d", // amber
    "#ffee58", // muted yellow
    "#81c784", // spring green
    "#4dd0e1", // cyan
    "#7986cb", // indigo
    "#ba68c8", // orchid
    "#f06292", // pink
]);

/** Number of colors in the palette. Public for docs / tests. */
export const PEER_COLOR_COUNT = PEER_COLOR_PALETTE.length;

/**
 * Deterministic peer color: FNV-1a hash of the string peerId mod
 * `PEER_COLOR_PALETTE.length`. Exported so a caller wanting to
 * render a per-peer badge in a non-editor surface (e.g. an "@alice
 * is typing" pill) picks the SAME shade the cursor overlay uses.
 */
export function peerColor(peerId: string): string {
    const idx = fnv1aBucket(peerId, PEER_COLOR_PALETTE.length);
    return PEER_COLOR_PALETTE[idx]!;
}

/**
 * Options for `createLoroEphemeralPresence` — transport-agnostic.
 */
export interface LoroEphemeralPresenceOptions {
    /** Peer identity (typically the store's own `peerId`). */
    peerId: string;
    /** Display name for this peer. Optional. */
    displayName?: string;
    /**
     * Callback fired with Loro-encoded bytes whenever this peer's
     * ephemeral state changes locally. The transport layer (the doc
     * store) forwards these to remote peers, and the remote side's
     * handle calls `applyRemote(bytes)` to import them.
     *
     * If `undefined`, this handle is single-tab (local-only) and
     * doesn't broadcast — useful for tests + single-peer demos.
     */
    send?: (bytes: Uint8Array) => void;
    /**
     * TTL for ephemeral entries in ms. Defaults to 15000. Loro's
     * `EphemeralStore` prunes on its own periodic cleanup tick;
     * this wrapper additionally filters `list()` output by
     * `lastActive` so a caller polling on a slower cadence sees
     * consistent results.
     */
    ttlMs?: number;
    /**
     * Debounce interval for `updateEphemeral`. Defaults to 100ms.
     * Set to `0` to disable debouncing.
     */
    debounceMs?: number;
    /**
     * Clock injection for tests. Defaults to `Date.now`.
     */
    now?: () => number;
    /**
     * Pre-imported `EphemeralStore` constructor. Callers that
     * already import `loro-crdt` up-front pass this to avoid the
     * dynamic-import await.
     */
    ephemeralStoreCtor?: typeof EphemeralStore;
}

/**
 * The presence handle. `updateEphemeral(local)` merges local state
 * into this peer's entry (unchanged fields keep their prior value);
 * `subscribeEphemeral(fn)` fires `fn(peers)` whenever the observed
 * peer set changes (remote updates, TTL prune, local edits); the
 * `peers` argument is the current snapshot — TTL-pruned, sorted by
 * peerId for stable render order.
 */
export interface LoroEphemeralPresenceHandle {
    /** The peer id this handle broadcasts as. */
    readonly peerId: string;
    /** Deterministic color derived from `peerId`. */
    readonly color: string;
    /**
     * Merge `local` into this peer's current ephemeral entry and
     * fan the resulting record to remote peers via the `send`
     * callback. Debounced by `debounceMs`.
     *
     * Passing `null` for `cursor` / `selection` explicitly clears
     * that field; omitting a field keeps its current value.
     */
    updateEphemeral(local: Partial<EphemeralPresence>): void;
    /**
     * Force any pending debounced update to fire immediately.
     * Useful when a caller wants a deterministic push before a
     * teardown (dispose) or before a test assertion.
     */
    flush(): void;
    /** Snapshot the current TTL-filtered peer set (own peer included). */
    list(): EphemeralPresence[];
    /**
     * Subscribe to peer-set changes. Fires immediately with the
     * current snapshot (so the caller doesn't need a separate first-
     * paint bootstrapping call) and again on every observed change.
     * Returns an unsubscribe fn.
     */
    subscribeEphemeral(
        fn: (peers: EphemeralPresence[]) => void,
    ): () => void;
    /** Feed remote-side bytes into this handle. */
    applyRemote(bytes: Uint8Array): void;
    /** Tear down the debouncer + Loro EphemeralStore. */
    dispose(): void;
}

/**
 * Create a presence handle backed by Loro's `EphemeralStore`. Sync
 * form: caller passes `ephemeralStoreCtor` (typically already-
 * imported alongside `LoroDoc`).
 */
export function createLoroEphemeralPresenceSync(
    options: LoroEphemeralPresenceOptions & {
        ephemeralStoreCtor: typeof EphemeralStore;
    },
): LoroEphemeralPresenceHandle {
    return buildHandle(options, options.ephemeralStoreCtor);
}

/**
 * Async form — same shape as the sync form but returns a
 * `Promise`. Kept as an ergonomic alternative for callers that
 * already have async context (a page's boot flow). Both forms
 * require `ephemeralStoreCtor` in `options`; a caller that wants
 * to skip the import ceremony can add
 * `import { EphemeralStore } from "loro-crdt"` at the top of their
 * module. The dynamic-import approach was removed to keep this
 * package tree-shakable — see loro-store's static Loro import
 * which the doc-store path already pulls into the bundle graph.
 */
export async function createLoroEphemeralPresence(
    options: LoroEphemeralPresenceOptions & {
        ephemeralStoreCtor: typeof EphemeralStore;
    },
): Promise<LoroEphemeralPresenceHandle> {
    return buildHandle(options, options.ephemeralStoreCtor);
}

function buildHandle(
    options: LoroEphemeralPresenceOptions,
    EphemeralStoreCtor: typeof EphemeralStore,
): LoroEphemeralPresenceHandle {
    const peerId = options.peerId;
    const displayName = options.displayName;
    const ttlMs = options.ttlMs ?? 15_000;
    const debounceMs = options.debounceMs ?? 100;
    const now = options.now ?? (() => Date.now());
    const send = options.send;
    const color = peerColor(peerId);

    // Loro's EphemeralStore takes a timeout ctor arg in ms. Loro's
    // own periodic cleanup uses that; the wrapper additionally
    // TTL-filters on the read path (in case the caller polls faster
    // than Loro's cleanup tick).
    const ephemeral: EphemeralStore = new EphemeralStoreCtor(ttlMs);

    // The presence entry we broadcast under our own peerId key.
    let ownEntry: EphemeralPresence = {
        peerId,
        displayName,
        cursor: null,
        selection: null,
        color,
        lastActive: now(),
    };
    // Seed the store so `list()` shows our own entry immediately —
    // even before the first `updateEphemeral`.
    ephemeral.set(peerId, toValue(ownEntry));

    const listeners = new Set<(peers: EphemeralPresence[]) => void>();
    let disposed = false;
    let debounceTimer: ReturnType<typeof setTimeout> | null = null;
    let pending: Partial<EphemeralPresence> | null = null;

    // Fan a Loro-side event to our subscribers on every state
    // change (local set, remote apply, or TTL prune).
    const unsubEphemeral = ephemeral.subscribe((_event: EphemeralStoreEvent) => {
        if (disposed) return;
        notifyListeners();
    });

    // Local updates: whenever we call `set(...)`, Loro produces
    // encoded bytes that MUST fan to remote peers.
    let unsubLocal: (() => void) | null = null;
    if (send) {
        unsubLocal = ephemeral.subscribeLocalUpdates((bytes: Uint8Array) => {
            if (disposed) return;
            try {
                send(bytes);
            } catch (err) {
                // eslint-disable-next-line no-console
                console.warn(
                    "[rich-text-doc-loro/ephemeral] send callback threw",
                    err,
                );
            }
        });
    }

    function notifyListeners(): void {
        const snap = snapshot();
        for (const l of [...listeners]) {
            try {
                l(snap);
            } catch (err) {
                // eslint-disable-next-line no-console
                console.error(
                    "[rich-text-doc-loro/ephemeral] listener threw",
                    err,
                );
            }
        }
    }

    function snapshot(): EphemeralPresence[] {
        const threshold = now() - ttlMs;
        const states = ephemeral.getAllStates();
        const out: EphemeralPresence[] = [];
        for (const key of Object.keys(states)) {
            const raw = states[key];
            const parsed = fromValue(raw);
            if (!parsed) continue;
            if (parsed.lastActive < threshold) continue;
            out.push(parsed);
        }
        out.sort((a, b) =>
            a.peerId < b.peerId ? -1 : a.peerId > b.peerId ? 1 : 0,
        );
        return out;
    }

    function commit(): void {
        debounceTimer = null;
        if (!pending) return;
        const merged: EphemeralPresence = {
            peerId: ownEntry.peerId,
            displayName:
                "displayName" in pending
                    ? pending.displayName
                    : ownEntry.displayName,
            cursor: "cursor" in pending ? pending.cursor ?? null : ownEntry.cursor,
            selection:
                "selection" in pending
                    ? pending.selection ?? null
                    : ownEntry.selection,
            color: ownEntry.color, // never overridden
            lastActive: now(),
        };
        ownEntry = merged;
        pending = null;
        // `set` fires `subscribeLocalUpdates` — the encoded bytes
        // fan to remote peers via the `send` callback.
        ephemeral.set(peerId, toValue(merged));
    }

    return {
        peerId,
        color,

        updateEphemeral(local: Partial<EphemeralPresence>): void {
            if (disposed) return;
            pending = { ...(pending ?? {}), ...local };
            if (debounceMs <= 0) {
                commit();
                return;
            }
            if (debounceTimer) return; // trailing-edge coalesce
            debounceTimer = setTimeout(commit, debounceMs);
        },

        flush(): void {
            if (debounceTimer) {
                clearTimeout(debounceTimer);
                debounceTimer = null;
                commit();
            }
        },

        list(): EphemeralPresence[] {
            return snapshot();
        },

        subscribeEphemeral(
            fn: (peers: EphemeralPresence[]) => void,
        ): () => void {
            listeners.add(fn);
            // Fire immediately with the current snapshot.
            try {
                fn(snapshot());
            } catch (err) {
                // eslint-disable-next-line no-console
                console.error(
                    "[rich-text-doc-loro/ephemeral] listener threw",
                    err,
                );
            }
            return () => {
                listeners.delete(fn);
            };
        },

        applyRemote(bytes: Uint8Array): void {
            if (disposed) return;
            try {
                ephemeral.apply(bytes);
            } catch (err) {
                // eslint-disable-next-line no-console
                console.warn(
                    "[rich-text-doc-loro/ephemeral] applyRemote failed",
                    err,
                );
            }
        },

        dispose(): void {
            if (disposed) return;
            disposed = true;
            if (debounceTimer) {
                clearTimeout(debounceTimer);
                debounceTimer = null;
            }
            try {
                unsubEphemeral();
            } catch {
                // ignore
            }
            if (unsubLocal) {
                try {
                    unsubLocal();
                } catch {
                    // ignore
                }
                unsubLocal = null;
            }
            listeners.clear();
            try {
                ephemeral.destroy();
            } catch {
                // ignore
            }
        },
    };
}

// ---------------------------------------------------------------------------
// Serialization: EphemeralPresence <-> Loro `Value`.
// ---------------------------------------------------------------------------

// Loro's `Value` doesn't natively describe `null` cleanly across
// languages, so we serialize the record as a JSON-shaped map. Only
// scalar + array + map are safe; we serialize nested positions as
// `[blockIndex, offset]` tuples.
type PositionTuple = readonly [number, number];

function positionToTuple(p: EphemeralPosition): PositionTuple {
    return [p.blockIndex, p.offset] as const;
}

function tupleToPosition(t: unknown): EphemeralPosition | null {
    if (!Array.isArray(t) || t.length !== 2) return null;
    const [a, b] = t;
    if (typeof a !== "number" || typeof b !== "number") return null;
    return { blockIndex: a, offset: b };
}

function toValue(p: EphemeralPresence): Value {
    const record: Record<string, Value> = {
        peerId: p.peerId,
        color: p.color,
        lastActive: p.lastActive,
    };
    if (p.displayName !== undefined) record["displayName"] = p.displayName;
    if (p.cursor) {
        record["cursor"] = positionToTuple(p.cursor) as unknown as Value;
    }
    if (p.selection) {
        record["selectionAnchor"] = positionToTuple(
            p.selection.anchor,
        ) as unknown as Value;
        record["selectionFocus"] = positionToTuple(
            p.selection.focus,
        ) as unknown as Value;
    }
    return record as unknown as Value;
}

function fromValue(v: unknown): EphemeralPresence | null {
    if (!v || typeof v !== "object") return null;
    const rec = v as Record<string, unknown>;
    const peerIdRaw = rec["peerId"];
    const colorRaw = rec["color"];
    const lastActiveRaw = rec["lastActive"];
    if (typeof peerIdRaw !== "string") return null;
    if (typeof colorRaw !== "string") return null;
    if (typeof lastActiveRaw !== "number") return null;
    const cursor = "cursor" in rec ? tupleToPosition(rec["cursor"]) : null;
    let selection: EphemeralPresence["selection"] = null;
    if ("selectionAnchor" in rec && "selectionFocus" in rec) {
        const a = tupleToPosition(rec["selectionAnchor"]);
        const f = tupleToPosition(rec["selectionFocus"]);
        if (a && f) selection = { anchor: a, focus: f };
    }
    const displayNameRaw = rec["displayName"];
    return {
        peerId: peerIdRaw,
        displayName:
            typeof displayNameRaw === "string" ? displayNameRaw : undefined,
        cursor,
        selection,
        color: colorRaw,
        lastActive: lastActiveRaw,
    };
}

// ---------------------------------------------------------------------------
// Hash helper — FNV-1a mod N. Kept private; the peerColor helper is
// the only public consumer.
// ---------------------------------------------------------------------------

function fnv1aBucket(s: string, buckets: number): number {
    // 32-bit FNV-1a — plenty of dispersion for a mod-8 bucket.
    let hash = 0x811c9dc5;
    for (let i = 0; i < s.length; i++) {
        hash ^= s.charCodeAt(i);
        // Multiply by the 32-bit FNV prime, keep 32-bit lane.
        hash = (hash * 0x01000193) >>> 0;
    }
    return hash % buckets;
}
