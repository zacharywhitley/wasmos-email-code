// @wasmos/rich-text-doc-loro — tests.
//
// Cover:
//   * store lifecycle — create / list / delete
//   * apply-patch happy path (JSON payload)
//   * apply-patch conflict via expected-version
//   * apply-patch invalid patch shapes
//   * subscribe fan-out — one write, N subscribers
//   * cross-tab convergence via paired BroadcastChannel mock
//   * concurrent conflicting edits converge (real Loro semantics)
//   * presence — heartbeat + timeout + display-name update
//   * detectPayloadKind on JSON / Loro / unknown / whitespace
//   * dispose tears down interval + channel

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import {
    LORO_UPDATE_MAGIC,
    createLoroCrdtDocumentStore,
    detectPayloadKind,
    type BroadcastChannelLike,
    type LoroCrdtDocumentStore,
} from "./loro-store.js";

// -----------------------------------------------------------------------------
// Paired BroadcastChannel mock — two tabs in one process.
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
                // Ape BroadcastChannel's async delivery: postMessage
                // is fire-and-forget; the receiving side sees the
                // message on a microtask. Deferring here keeps the
                // send-flow race-free from the sender's perspective.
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
        // Structured-clone-ish — JSON round-trip via Array bytes;
        // the store's wire format already ships bytes as
        // `number[]` for portability.
        const clone = JSON.parse(JSON.stringify(data));
        this.bus.dispatch(this, clone);
    }
    close(): void {
        this.bus.unregister(this);
        this.onmessage = null;
    }
}

// -----------------------------------------------------------------------------
// Fixtures
// -----------------------------------------------------------------------------

const encoder = new TextEncoder();

function jsonPayload(state: unknown): Uint8Array {
    return encoder.encode(JSON.stringify(state));
}

const HELLO_STATE = {
    root: {
        children: [
            {
                type: "paragraph",
                children: [{ type: "text", text: "hello world" }],
            },
        ],
        direction: null,
        format: "",
        indent: 0,
        type: "root",
        version: 1,
    },
};

const WORLD_STATE = {
    root: {
        children: [
            {
                type: "paragraph",
                children: [{ type: "text", text: "world hello" }],
            },
        ],
        direction: null,
        format: "",
        indent: 0,
        type: "root",
        version: 1,
    },
};

// -----------------------------------------------------------------------------
// Suites
// -----------------------------------------------------------------------------

describe("detectPayloadKind", () => {
    it("recognises JSON payloads with leading `{`", () => {
        expect(detectPayloadKind(encoder.encode("{\"k\":1}"))).toBe("json");
    });
    it("skips leading whitespace before `{`", () => {
        expect(detectPayloadKind(encoder.encode("   \n\t{}"))).toBe("json");
    });
    it("recognises the Loro magic prefix", () => {
        const bytes = new Uint8Array([...LORO_UPDATE_MAGIC, 0x00, 0x00]);
        expect(detectPayloadKind(bytes)).toBe("loro");
    });
    it("returns unknown for empty payloads", () => {
        expect(detectPayloadKind(new Uint8Array())).toBe("unknown");
    });
    it("returns unknown for random payloads", () => {
        expect(detectPayloadKind(new Uint8Array([1, 2, 3, 4]))).toBe("unknown");
    });
});

describe("createLoroCrdtDocumentStore — single-store lifecycle", () => {
    let store: LoroCrdtDocumentStore;
    let idCounter: number;
    let clock: number;

    beforeEach(() => {
        idCounter = 0;
        clock = 1_700_000_000_000;
        store = createLoroCrdtDocumentStore({
            channel: null, // single-tab; no channel
            peerId: "alice",
            displayName: "Alice",
            presenceHeartbeatMs: 0,
            now: () => clock,
            nextId: () => `doc-${++idCounter}`,
        });
    });

    afterEach(() => {
        store.dispose();
    });

    it("createDocument mints an id, records ts, version 0", async () => {
        const meta = await store.createDocument("Intro");
        expect(meta).toMatchObject({
            id: "doc-1",
            title: "Intro",
            version: 0n,
            createdAtMs: BigInt(clock),
            updatedAtMs: BigInt(clock),
            updatedBy: "alice",
        });
    });

    it("createDocument rejects an empty title", async () => {
        await expect(store.createDocument("")).rejects.toThrow(/invalid title/);
    });

    it("listDocuments sorts by id ascending", async () => {
        await store.createDocument("A");
        await store.createDocument("B");
        const list = await store.listDocuments();
        expect(list.map((d) => d.id)).toEqual(["doc-1", "doc-2"]);
    });

    it("deleteDocument removes it from the list", async () => {
        const meta = await store.createDocument("A");
        await store.deleteDocument(meta.id);
        const list = await store.listDocuments();
        expect(list).toEqual([]);
    });

    it("deleteDocument throws not-found for a missing id", async () => {
        await expect(store.deleteDocument("nope")).rejects.toThrow(/not found/);
    });

    it("applyPatch(JSON) writes state; load() reads it back", async () => {
        const meta = await store.createDocument("A");
        const doc = store.document(meta.id);
        const v1 = await doc.applyPatch(jsonPayload(HELLO_STATE));
        expect(v1).toBe(1n);
        const bytes = await doc.load();
        expect(JSON.parse(new TextDecoder().decode(bytes))).toEqual(HELLO_STATE);
    });

    it("applyPatch rejects empty bytes", async () => {
        const meta = await store.createDocument("A");
        const doc = store.document(meta.id);
        await expect(doc.applyPatch(new Uint8Array())).rejects.toThrow(
            /invalid patch/,
        );
    });

    it("applyPatch rejects unknown-magic bytes", async () => {
        const meta = await store.createDocument("A");
        const doc = store.document(meta.id);
        await expect(
            doc.applyPatch(new Uint8Array([0xde, 0xad, 0xbe, 0xef, 0x00])),
        ).rejects.toThrow(/invalid patch/);
    });

    it("applyPatch respects expected-version", async () => {
        const meta = await store.createDocument("A");
        const doc = store.document(meta.id);
        await doc.applyPatch(jsonPayload(HELLO_STATE)); // v1
        // Stale expected — must conflict.
        await expect(
            doc.applyPatch(jsonPayload(WORLD_STATE), 0n),
        ).rejects.toThrow(/conflict/);
        // Correct expected — succeeds.
        const v2 = await doc.applyPatch(jsonPayload(WORLD_STATE), 1n);
        expect(v2).toBe(2n);
    });

    it("subscribe fan-out — one write reaches every subscriber", async () => {
        const meta = await store.createDocument("A");
        const doc = store.document(meta.id);
        const sub1 = doc.subscribe();
        const sub2 = doc.subscribe();
        const p1 = sub1.next();
        const p2 = sub2.next();
        await doc.applyPatch(jsonPayload(HELLO_STATE));
        const [b1, b2] = await Promise.all([p1, p2]);
        expect(JSON.parse(new TextDecoder().decode(b1))).toEqual(HELLO_STATE);
        expect(JSON.parse(new TextDecoder().decode(b2))).toEqual(HELLO_STATE);
        sub1.close();
        sub2.close();
    });

    it("subscribe buffers patches emitted before the first next()", async () => {
        const meta = await store.createDocument("A");
        const doc = store.document(meta.id);
        const sub = doc.subscribe();
        await doc.applyPatch(jsonPayload(HELLO_STATE));
        await doc.applyPatch(jsonPayload(WORLD_STATE));
        const first = await sub.next();
        expect(JSON.parse(new TextDecoder().decode(first))).toEqual(HELLO_STATE);
        const second = await sub.next();
        expect(JSON.parse(new TextDecoder().decode(second))).toEqual(WORLD_STATE);
        sub.close();
    });

    it("deleteDocument closes every open subscription with not-found", async () => {
        const meta = await store.createDocument("A");
        const doc = store.document(meta.id);
        const sub = doc.subscribe();
        const p = sub.next();
        await store.deleteDocument(meta.id);
        await expect(p).rejects.toThrow(/not found/);
    });
});

describe("createLoroCrdtDocumentStore — cross-tab via paired BroadcastChannel", () => {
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
        });
        storeB = createLoroCrdtDocumentStore({
            channel: new PairedChannel(bus),
            peerId: "bob",
            displayName: "Bob",
            presenceHeartbeatMs: 0,
        });
    });

    afterEach(() => {
        storeA.dispose();
        storeB.dispose();
    });

    async function flushMicrotasks(n = 4): Promise<void> {
        for (let i = 0; i < n; i++) await Promise.resolve();
    }

    it("Alice's edit reaches Bob's subscribe within a microtask cycle", async () => {
        const metaA = await storeA.createDocument("Shared");
        const docA = storeA.document(metaA.id);
        // Bob doesn't have the document yet — his side opens on demand.
        const docB = storeB.document(metaA.id);
        const subB = docB.subscribe();
        const pB = subB.next();
        await docA.applyPatch(jsonPayload(HELLO_STATE));
        const bytes = await pB;
        expect(JSON.parse(new TextDecoder().decode(bytes))).toEqual(HELLO_STATE);
        subB.close();
    });

    it("Bob's load() sees Alice's state after cross-tab converge", async () => {
        const metaA = await storeA.createDocument("Shared");
        const docA = storeA.document(metaA.id);
        await docA.applyPatch(jsonPayload(HELLO_STATE));
        await flushMicrotasks();
        const docB = storeB.document(metaA.id);
        const bytes = await docB.load();
        expect(JSON.parse(new TextDecoder().decode(bytes))).toEqual(HELLO_STATE);
    });

    it("concurrent conflicting edits converge across both tabs", async () => {
        const metaA = await storeA.createDocument("Shared");
        const docA = storeA.document(metaA.id);
        const docB = storeB.document(metaA.id);
        // Seed both sides with a common baseline so Loro has a shared
        // history before the conflicting edits.
        await docA.applyPatch(jsonPayload(HELLO_STATE));
        await flushMicrotasks();
        // Concurrent edits from both peers.
        await docA.applyPatch(jsonPayload(WORLD_STATE));
        const otherState = {
            ...HELLO_STATE,
            root: {
                ...HELLO_STATE.root,
                children: [
                    {
                        type: "paragraph",
                        children: [{ type: "text", text: "bob's edit" }],
                    },
                ],
            },
        };
        await docB.applyPatch(jsonPayload(otherState));
        await flushMicrotasks(16);
        const finalA = JSON.parse(new TextDecoder().decode(await docA.load()));
        const finalB = JSON.parse(new TextDecoder().decode(await docB.load()));
        // Real CRDT convergence — both tabs land on the SAME state.
        expect(finalA).toEqual(finalB);
    });

    it("version bumps monotonically on cross-tab imports", async () => {
        const metaA = await storeA.createDocument("Shared");
        const docA = storeA.document(metaA.id);
        const docB = storeB.document(metaA.id);
        const v1 = await docA.applyPatch(jsonPayload(HELLO_STATE));
        expect(v1).toBe(1n);
        await flushMicrotasks();
        // Bob's metadata should also have bumped from the import.
        const bMeta = await docB.getMetadata();
        expect(bMeta.version).toBeGreaterThanOrEqual(1n);
    });

    it("presence discovers the other peer on join", async () => {
        // Both stores were constructed above; each broadcasts its
        // presence on boot. After a microtask cycle both mirrors
        // should hold the peer set.
        await new Promise((r) => setTimeout(r, 5));
        const aPresence = storeA.presence().get();
        const bPresence = storeB.presence().get();
        const aIds = new Set(aPresence.map((p) => p.peerId));
        const bIds = new Set(bPresence.map((p) => p.peerId));
        expect(aIds.has("alice")).toBe(true);
        expect(aIds.has("bob")).toBe(true);
        expect(bIds.has("alice")).toBe(true);
        expect(bIds.has("bob")).toBe(true);
    });

    it("presence.subscribe fires on remote peer join", async () => {
        // Third store joins after A + B are up.
        let fires = 0;
        const unsub = storeA.presence().subscribe(() => {
            fires += 1;
        });
        const storeC = createLoroCrdtDocumentStore({
            channel: new PairedChannel(bus),
            peerId: "carol",
            displayName: "Carol",
            presenceHeartbeatMs: 0,
        });
        await new Promise((r) => setTimeout(r, 5));
        expect(fires).toBeGreaterThan(0);
        expect(storeA.presence().get().find((p) => p.peerId === "carol"))
            .toBeDefined();
        unsub();
        storeC.dispose();
    });
});

describe("createLoroCrdtDocumentStore — presence timeout", () => {
    it("expires stale presence entries via clock advance", async () => {
        let clock = 1_000_000;
        const store = createLoroCrdtDocumentStore({
            channel: null,
            peerId: "alice",
            displayName: "Alice",
            presenceHeartbeatMs: 0,
            presenceTimeoutMs: 5_000,
            now: () => clock,
        });
        expect(store.presence().get()).toHaveLength(1);
        clock += 10_000; // beyond the timeout
        expect(store.presence().get()).toHaveLength(0);
        store.dispose();
    });

    it("setDisplayName updates presence + fires listeners", async () => {
        const store = createLoroCrdtDocumentStore({
            channel: null,
            peerId: "alice",
            displayName: "Alice",
            presenceHeartbeatMs: 0,
        });
        let fires = 0;
        store.presence().subscribe(() => {
            fires += 1;
        });
        store.presence().setDisplayName("Alice-of-Wonderland");
        expect(fires).toBe(1);
        const entry = store.presence().get().find((p) => p.peerId === "alice");
        expect(entry?.displayName).toBe("Alice-of-Wonderland");
        store.dispose();
    });
});

describe("createLoroCrdtDocumentStore — dispose", () => {
    it("dispose is idempotent + tears down subscriptions", async () => {
        const store = createLoroCrdtDocumentStore({
            channel: null,
            peerId: "alice",
            presenceHeartbeatMs: 0,
        });
        const meta = await store.createDocument("A");
        const sub = store.document(meta.id).subscribe();
        store.dispose();
        // Second dispose call is a no-op.
        expect(() => store.dispose()).not.toThrow();
        // The subscription's next() should immediately reject
        // (either from the closed subscription or from doc gone).
        await expect(sub.next()).rejects.toThrow();
    });
});
