// @wasmos/rich-text-doc-loro/ephemeral — tests.
//
// Cover the ephemeral-store integration and the per-doc handle path
// exposed on `LoroCrdtDocumentStore` when `enableEphemeral: true`.
//
// Scope:
//   * `peerColor` determinism + palette-boundedness.
//   * `updateEphemeral` merges + broadcasts (via the send callback).
//   * Debounce coalesces rapid updates onto the trailing edge.
//   * `flush` forces immediate emission.
//   * `applyRemote` bytes land in the subscriber snapshot.
//   * TTL prunes stale peers on both read + snapshot.
//   * Store-level: cross-tab ephemeral fans through the channel
//     (paired-channel bus), routed by docId + dropping self-echo.
//   * Store-level: two docs on same store don't cross-talk ephemeral.
//   * Store-level: `enableEphemeral: false` is a compile+runtime no-op.

import { EphemeralStore } from "loro-crdt";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import {
    createLoroCrdtDocumentStore,
    type BroadcastChannelLike,
    type LoroCrdtDocumentStore,
} from "./loro-store.js";
import {
    PEER_COLOR_COUNT,
    PEER_COLOR_PALETTE,
    createLoroEphemeralPresenceSync,
    peerColor,
    type EphemeralPresence,
    type LoroEphemeralPresenceHandle,
} from "./ephemeral.js";

// -----------------------------------------------------------------------------
// Paired-channel bus (same shape as loro-store.test.ts). Kept local
// to avoid an inter-test-file coupling.
// -----------------------------------------------------------------------------

class PairedChannelBus {
    private channels: PairedChannel[] = [];
    register(ch: PairedChannel): void {
        this.channels.push(ch);
    }
    unregister(ch: PairedChannel): void {
        this.channels = this.channels.filter((c) => c !== ch);
    }
    dispatch(from: PairedChannel, data: unknown): void {
        for (const ch of this.channels) {
            if (ch === from) continue;
            const handler = ch.onmessage;
            if (handler) {
                queueMicrotask(() => handler({ data }));
            }
        }
    }
}

class PairedChannel implements BroadcastChannelLike {
    onmessage: ((ev: { data: unknown }) => void) | null = null;
    constructor(private bus: PairedChannelBus) {
        bus.register(this);
    }
    postMessage(data: unknown): void {
        const clone = JSON.parse(JSON.stringify(data));
        this.bus.dispatch(this, clone);
    }
    close(): void {
        this.bus.unregister(this);
        this.onmessage = null;
    }
}

// -----------------------------------------------------------------------------
// peerColor
// -----------------------------------------------------------------------------

describe("peerColor", () => {
    it("returns a color from the fixed palette", () => {
        for (const id of ["alice", "bob", "carol", "dan", "eve", "frank"]) {
            expect(PEER_COLOR_PALETTE).toContain(peerColor(id));
        }
    });
    it("is deterministic — same id, same color", () => {
        const a1 = peerColor("alice");
        const a2 = peerColor("alice");
        expect(a1).toBe(a2);
    });
    it("spreads across the palette in reasonable buckets", () => {
        // Not a strict-uniformity test — just that we hit at least
        // three distinct colors across 40 ids. FNV-1a on natural
        // strings distributes well past that.
        const seen = new Set<string>();
        for (let i = 0; i < 40; i++) seen.add(peerColor(`peer-${i}`));
        expect(seen.size).toBeGreaterThanOrEqual(3);
    });
    it("PEER_COLOR_COUNT matches the palette length", () => {
        expect(PEER_COLOR_COUNT).toBe(PEER_COLOR_PALETTE.length);
    });
});

// -----------------------------------------------------------------------------
// Handle-level: build directly, exercise send/apply seam
// -----------------------------------------------------------------------------

describe("createLoroEphemeralPresenceSync — handle-level", () => {
    let handle: LoroEphemeralPresenceHandle;
    let sent: Uint8Array[];
    let clock: number;

    beforeEach(() => {
        sent = [];
        clock = 1_000_000;
        handle = createLoroEphemeralPresenceSync({
            peerId: "alice",
            displayName: "Alice",
            send: (bytes) => {
                sent.push(bytes);
            },
            debounceMs: 0, // sync-emit for deterministic tests
            ttlMs: 5_000,
            now: () => clock,
            ephemeralStoreCtor: EphemeralStore,
        });
    });

    afterEach(() => {
        handle.dispose();
    });

    it("seeds the presence list with own peer immediately", () => {
        const list = handle.list();
        expect(list).toHaveLength(1);
        expect(list[0]!.peerId).toBe("alice");
        expect(list[0]!.color).toBe(peerColor("alice"));
    });

    it("updateEphemeral merges cursor + selection into own entry", () => {
        handle.updateEphemeral({
            cursor: { blockIndex: 2, offset: 5 },
        });
        const list = handle.list();
        expect(list[0]!.cursor).toEqual({ blockIndex: 2, offset: 5 });
        expect(list[0]!.selection).toBeNull();

        handle.updateEphemeral({
            selection: {
                anchor: { blockIndex: 0, offset: 0 },
                focus: { blockIndex: 0, offset: 10 },
            },
        });
        const list2 = handle.list();
        // Cursor stays; selection now populated.
        expect(list2[0]!.cursor).toEqual({ blockIndex: 2, offset: 5 });
        expect(list2[0]!.selection).toEqual({
            anchor: { blockIndex: 0, offset: 0 },
            focus: { blockIndex: 0, offset: 10 },
        });
    });

    it("updateEphemeral(cursor:null) explicitly clears the cursor", () => {
        handle.updateEphemeral({ cursor: { blockIndex: 1, offset: 3 } });
        expect(handle.list()[0]!.cursor).not.toBeNull();
        handle.updateEphemeral({ cursor: null });
        expect(handle.list()[0]!.cursor).toBeNull();
    });

    it("emits bytes on send after every commit", () => {
        expect(sent.length).toBe(0);
        handle.updateEphemeral({ cursor: { blockIndex: 0, offset: 0 } });
        expect(sent.length).toBeGreaterThanOrEqual(1);
    });

    it("applyRemote imports another peer's entry into the snapshot", () => {
        // Second handle in an isolated store — send its bytes into
        // ours via applyRemote.
        const bobSent: Uint8Array[] = [];
        const bob = createLoroEphemeralPresenceSync({
            peerId: "bob",
            displayName: "Bob",
            debounceMs: 0,
            ttlMs: 5_000,
            now: () => clock,
            ephemeralStoreCtor: EphemeralStore,
            send: (b) => bobSent.push(b),
        });
        bob.updateEphemeral({
            cursor: { blockIndex: 3, offset: 7 },
        });
        // Feed bob's bytes into alice.
        for (const b of bobSent) handle.applyRemote(b);
        const list = handle.list();
        expect(list.map((p) => p.peerId).sort()).toEqual(["alice", "bob"]);
        const bobEntry = list.find((p) => p.peerId === "bob");
        expect(bobEntry?.cursor).toEqual({ blockIndex: 3, offset: 7 });
        expect(bobEntry?.color).toBe(peerColor("bob"));
        bob.dispose();
    });

    it("TTL prunes stale peers on snapshot", () => {
        // Bob joins.
        const bobSent: Uint8Array[] = [];
        const bob = createLoroEphemeralPresenceSync({
            peerId: "bob",
            debounceMs: 0,
            ttlMs: 5_000,
            now: () => clock,
            ephemeralStoreCtor: EphemeralStore,
            send: (b) => bobSent.push(b),
        });
        bob.updateEphemeral({ cursor: { blockIndex: 0, offset: 0 } });
        for (const b of bobSent) handle.applyRemote(b);
        expect(handle.list()).toHaveLength(2);
        // Advance clock past the TTL — bob's entry (lastActive
        // clock=1_000_000) is now older than ttlMs. Alice's own
        // entry lastActive updates each time she reads snapshot via
        // updateEphemeral, but bob's is frozen.
        clock += 10_000;
        const list = handle.list();
        // Bob pruned; alice's own entry might also be stale (she
        // hasn't updated). Both pruned by the read-time filter.
        expect(list.every((p) => p.peerId !== "bob")).toBe(true);
        bob.dispose();
    });

    it("subscribeEphemeral fires on the first call with the current snapshot", () => {
        const seen: EphemeralPresence[][] = [];
        const unsub = handle.subscribeEphemeral((peers) => seen.push(peers));
        expect(seen).toHaveLength(1);
        expect(seen[0]![0]!.peerId).toBe("alice");
        unsub();
    });

    it("subscribeEphemeral fires again when local state changes", () => {
        const seen: EphemeralPresence[][] = [];
        const unsub = handle.subscribeEphemeral((peers) => seen.push(peers));
        seen.length = 0;
        handle.updateEphemeral({ cursor: { blockIndex: 1, offset: 2 } });
        expect(seen.length).toBeGreaterThan(0);
        unsub();
    });
});

// -----------------------------------------------------------------------------
// Debounce
// -----------------------------------------------------------------------------

describe("updateEphemeral debounce", () => {
    it("coalesces multiple updates onto a single trailing-edge emit", async () => {
        const sent: Uint8Array[] = [];
        const handle = createLoroEphemeralPresenceSync({
            peerId: "alice",
            debounceMs: 20,
            send: (b) => sent.push(b),
            ephemeralStoreCtor: EphemeralStore,
        });
        handle.updateEphemeral({ cursor: { blockIndex: 0, offset: 0 } });
        handle.updateEphemeral({ cursor: { blockIndex: 0, offset: 1 } });
        handle.updateEphemeral({ cursor: { blockIndex: 0, offset: 2 } });
        // Right after the burst: nothing sent yet.
        expect(sent.length).toBe(0);
        await new Promise((r) => setTimeout(r, 60));
        // One commit — the final offset.
        expect(sent.length).toBe(1);
        expect(handle.list()[0]!.cursor).toEqual({ blockIndex: 0, offset: 2 });
        handle.dispose();
    });

    it("flush() forces the pending debounced emit", () => {
        const sent: Uint8Array[] = [];
        const handle = createLoroEphemeralPresenceSync({
            peerId: "alice",
            debounceMs: 20,
            send: (b) => sent.push(b),
            ephemeralStoreCtor: EphemeralStore,
        });
        handle.updateEphemeral({ cursor: { blockIndex: 0, offset: 5 } });
        expect(sent.length).toBe(0);
        handle.flush();
        expect(sent.length).toBe(1);
        handle.dispose();
    });
});

// -----------------------------------------------------------------------------
// Store-level: `enableEphemeral: true` + paired-channel bus
// -----------------------------------------------------------------------------

describe("LoroCrdtDocumentStore — enableEphemeral cross-tab", () => {
    let bus: PairedChannelBus;
    let storeA: LoroCrdtDocumentStore;
    let storeB: LoroCrdtDocumentStore;

    beforeEach(() => {
        bus = new PairedChannelBus();
        storeA = createLoroCrdtDocumentStore({
            channel: new PairedChannel(bus),
            peerId: "alice",
            displayName: "Alice",
            presenceHeartbeatMs: 0,
            enableEphemeral: true,
            ephemeralDebounceMs: 0,
        });
        storeB = createLoroCrdtDocumentStore({
            channel: new PairedChannel(bus),
            peerId: "bob",
            displayName: "Bob",
            presenceHeartbeatMs: 0,
            enableEphemeral: true,
            ephemeralDebounceMs: 0,
        });
    });

    afterEach(() => {
        storeA.dispose();
        storeB.dispose();
    });

    async function flushMicrotasks(n = 8): Promise<void> {
        for (let i = 0; i < n; i++) await Promise.resolve();
    }

    it("alice's cursor update reaches bob's subscribeEphemeral", async () => {
        const meta = await storeA.createDocument("Shared");
        const docA = storeA.document(meta.id);
        const docB = storeB.document(meta.id);
        // Bob subscribes first (creating his handle triggers a
        // request; alice will re-broadcast to satisfy it).
        const bobSeen: EphemeralPresence[][] = [];
        const unsub = docB.subscribeEphemeral((peers) => bobSeen.push(peers));
        // Alice pushes her cursor.
        docA.updateEphemeral({
            cursor: { blockIndex: 1, offset: 4 },
        });
        await new Promise((r) => setTimeout(r, 60));
        // Bob's most recent snapshot has alice's entry.
        const last = bobSeen[bobSeen.length - 1]!;
        const aliceEntry = last.find((p) => p.peerId === "alice");
        expect(aliceEntry).toBeDefined();
        expect(aliceEntry?.cursor).toEqual({ blockIndex: 1, offset: 4 });
        unsub();
    });

    it("bob's selection reaches alice's subscribeEphemeral", async () => {
        const meta = await storeA.createDocument("Shared");
        const docA = storeA.document(meta.id);
        const docB = storeB.document(meta.id);
        const aliceSeen: EphemeralPresence[][] = [];
        const unsubA = docA.subscribeEphemeral((peers) =>
            aliceSeen.push(peers),
        );
        // Kick bob's handle to exist.
        docB.subscribeEphemeral(() => {});
        docB.updateEphemeral({
            selection: {
                anchor: { blockIndex: 0, offset: 2 },
                focus: { blockIndex: 0, offset: 7 },
            },
        });
        await new Promise((r) => setTimeout(r, 60));
        const last = aliceSeen[aliceSeen.length - 1]!;
        const bobEntry = last.find((p) => p.peerId === "bob");
        expect(bobEntry).toBeDefined();
        expect(bobEntry?.selection).toEqual({
            anchor: { blockIndex: 0, offset: 2 },
            focus: { blockIndex: 0, offset: 7 },
        });
        unsubA();
    });

    it("ephemeral is per-doc — page A cursor doesn't leak to page B", async () => {
        const pageA = await storeA.createDocument("Page A");
        const pageB = await storeA.createDocument("Page B");
        // Wait for cross-tab convergence of doc creation snapshots.
        await flushMicrotasks(4);
        const bobPageA = storeB.document(pageA.id);
        const bobPageB = storeB.document(pageB.id);
        const bobASeen: EphemeralPresence[][] = [];
        const bobBSeen: EphemeralPresence[][] = [];
        bobPageA.subscribeEphemeral((peers) => bobASeen.push(peers));
        bobPageB.subscribeEphemeral((peers) => bobBSeen.push(peers));
        // Alice pushes cursor ONLY on page A.
        const aliceA = storeA.document(pageA.id);
        aliceA.updateEphemeral({ cursor: { blockIndex: 5, offset: 0 } });
        await new Promise((r) => setTimeout(r, 60));
        const lastA = bobASeen[bobASeen.length - 1]!;
        const lastB = bobBSeen[bobBSeen.length - 1]!;
        // Page A's snapshot has alice with cursor set;
        // page B's snapshot has alice with NO cursor (or no alice
        // entry at all).
        const aliceInA = lastA.find((p) => p.peerId === "alice");
        expect(aliceInA?.cursor).toEqual({ blockIndex: 5, offset: 0 });
        const aliceInB = lastB.find((p) => p.peerId === "alice");
        // If alice's entry appears on page B, its cursor must NOT
        // be set (page A's cursor doesn't leak).
        if (aliceInB) expect(aliceInB.cursor).toBeNull();
    });

    it("self-echo is dropped — alice doesn't apply her own bytes back", async () => {
        const meta = await storeA.createDocument("Shared");
        const docA = storeA.document(meta.id);
        const seen: EphemeralPresence[][] = [];
        docA.subscribeEphemeral((peers) => seen.push(peers));
        docA.updateEphemeral({ cursor: { blockIndex: 4, offset: 4 } });
        await new Promise((r) => setTimeout(r, 60));
        // Alice's snapshot has exactly her own entry (bob hasn't
        // opened this doc yet). The self-echo path shouldn't double-
        // count her.
        const last = seen[seen.length - 1]!;
        const aliceEntries = last.filter((p) => p.peerId === "alice");
        expect(aliceEntries).toHaveLength(1);
    });

    it("color is deterministic across sessions — alice always same shade", async () => {
        const meta = await storeA.createDocument("Shared");
        const docA = storeA.document(meta.id);
        const docB = storeB.document(meta.id);
        const seenB: EphemeralPresence[][] = [];
        docB.subscribeEphemeral((peers) => seenB.push(peers));
        docA.updateEphemeral({ cursor: { blockIndex: 0, offset: 0 } });
        await new Promise((r) => setTimeout(r, 60));
        const last = seenB[seenB.length - 1]!;
        const aliceEntry = last.find((p) => p.peerId === "alice");
        expect(aliceEntry?.color).toBe(peerColor("alice"));
    });
});

// -----------------------------------------------------------------------------
// Store-level: default (enableEphemeral: false) — no-op
// -----------------------------------------------------------------------------

describe("LoroCrdtDocumentStore — enableEphemeral default off", () => {
    it("updateEphemeral is a no-op; subscribeEphemeral fires once with []", async () => {
        const store = createLoroCrdtDocumentStore({
            channel: null,
            peerId: "alice",
            presenceHeartbeatMs: 0,
        });
        const meta = await store.createDocument("A");
        const doc = store.document(meta.id);
        let seenCalls = 0;
        let lastPeers: EphemeralPresence[] | null = null;
        const unsub = doc.subscribeEphemeral((peers) => {
            seenCalls += 1;
            lastPeers = peers;
        });
        expect(seenCalls).toBe(1);
        expect(lastPeers).toEqual([]);
        // updateEphemeral must not throw.
        doc.updateEphemeral({
            cursor: { blockIndex: 0, offset: 0 },
        });
        // Still one call — no fan-out.
        expect(seenCalls).toBe(1);
        unsub();
        store.dispose();
    });
});
