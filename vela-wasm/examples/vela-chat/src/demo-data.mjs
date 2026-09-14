// examples/vela-chat/src/demo-data.mjs
//
// The chat demo's dataset provider. Serves the six tables (users,
// channels, channel_members, messages, presence, typing) via one
// `createMockDataset` handle per table (behind one `resolve(table)`
// seam). Every mutation flowing through `dataset.apply` fans the
// resulting delta through a BroadcastChannel keyed on
// `wasmos-chat-sync` so peer tabs mirror the change.
//
// This mirrors the vela-kanban demo's `createKanbanProvider` shape
// with two adjustments:
//   1. Six tables instead of four.
//   2. Presence + typing are TRANSIENT — a production deployment
//      would carry them in shorter-lived storage (Redis / server-
//      side actor). In the demo they live in the same mock dataset
//      as the durable tables, which is convenient for the cross-tab
//      demo and legible for a reviewer.
//
// Cross-tab fan-out shape:
//
//   Tab A: user sends message
//     → dataset.insert("messages", [{ id, channel_id, ... }])
//     → mock provider mutates local state + emits delta locally
//     → mock provider ALSO postMessage's the ApplySpec to the channel
//   Tab B: receives channel message
//     → applies the same ApplySpec to its own dataset
//     → local mutation emits its own delta, which flows to Tab B's
//       message-stream renderer via `subscribeWithCallbacks`
//
// The channel payload carries an `originId` so a tab does NOT re-echo
// mutations it received (same anti-loop shape kanban uses).

import { createMockDataset } from "@wasmos/dataset/mock";
import { deleteRows, insert, update, upsert } from "@wasmos/dataset";

// ---------------------------------------------------------------------------
// Cell helpers — wire shape @wasmos/dataset consumes for rows +
// parameter binds.
// ---------------------------------------------------------------------------
const str = (val) => ({ tag: "string-cell", val });
const bool = (val) => ({ tag: "boolean-cell", val });
const tsc = (isoOrMs) => ({
    tag: "temporal-cell",
    val: BigInt(
        typeof isoOrMs === "number"
            ? isoOrMs
            : Date.parse(isoOrMs),
    ),
});
const row = (...cells) => ({ cells });

// ---------------------------------------------------------------------------
// Column schemas — kept in sync with docs/vela-phase-3-chat.md
// §"Data model". Column order matters — the `apply` / `subscribe`
// callers index cells by position (via the column-name lookup baked
// into createMockDataset's UPDATE / UPSERT handling).
// ---------------------------------------------------------------------------
const COLS_USERS = [
    { name: "id", type: { tag: "string-type" } },
    { name: "display_name", type: { tag: "string-type" } },
    { name: "role", type: { tag: "string-type" } },
];
const COLS_CHANNELS = [
    { name: "id", type: { tag: "string-type" } },
    { name: "title", type: { tag: "string-type" } },
    { name: "admin_only", type: { tag: "boolean-type" } },
];
const COLS_CHANNEL_MEMBERS = [
    { name: "channel_id", type: { tag: "string-type" } },
    { name: "user_id", type: { tag: "string-type" } },
];
const COLS_MESSAGES = [
    { name: "id", type: { tag: "string-type" } },
    { name: "channel_id", type: { tag: "string-type" } },
    { name: "author_id", type: { tag: "string-type" } },
    { name: "body", type: { tag: "string-type" } },
    { name: "ts", type: { tag: "temporal-type" } },
];
const COLS_PRESENCE = [
    { name: "user_id", type: { tag: "string-type" } },
    { name: "last_seen", type: { tag: "temporal-type" } },
];
const COLS_TYPING = [
    { name: "user_id", type: { tag: "string-type" } },
    { name: "channel_id", type: { tag: "string-type" } },
    { name: "last_typed_at", type: { tag: "temporal-type" } },
];

// ---------------------------------------------------------------------------
// Row constructors — lift JSON seed objects into Row shape.
// ---------------------------------------------------------------------------
function userRow(u) {
    return row(str(u.id), str(u.display_name), str(u.role));
}
function channelRow(c) {
    return row(str(c.id), str(c.title), bool(!!c.admin_only));
}
function channelMemberRow(m) {
    return row(str(m.channel_id), str(m.user_id));
}
function messageRow(m) {
    return row(
        str(m.id),
        str(m.channel_id),
        str(m.author_id),
        str(m.body),
        tsc(m.ts),
    );
}

// ---------------------------------------------------------------------------
// Row readers — turn a Row back into a JS-friendly object. Renderers
// consume these; keeping the readers here means the render side never
// touches raw cell tags.
// ---------------------------------------------------------------------------
export function readUserRow(r) {
    const [id, displayName, role] = r.cells;
    return {
        id: id.val,
        display_name: displayName.val,
        role: role.val,
    };
}
export function readChannelRow(r) {
    const [id, title, adminOnly] = r.cells;
    return {
        id: id.val,
        title: title.val,
        admin_only: adminOnly.val,
    };
}
export function readChannelMemberRow(r) {
    const [channelId, userId] = r.cells;
    return {
        channel_id: channelId.val,
        user_id: userId.val,
    };
}
export function readMessageRow(r) {
    const [id, channelId, authorId, body, ts] = r.cells;
    return {
        id: id.val,
        channel_id: channelId.val,
        author_id: authorId.val,
        body: body.val,
        ts: Number(ts.val),
    };
}
export function readPresenceRow(r) {
    const [userId, lastSeen] = r.cells;
    return {
        user_id: userId.val,
        last_seen: Number(lastSeen.val),
    };
}
export function readTypingRow(r) {
    const [userId, channelId, lastTypedAt] = r.cells;
    return {
        user_id: userId.val,
        channel_id: channelId.val,
        last_typed_at: Number(lastTypedAt.val),
    };
}

// ---------------------------------------------------------------------------
// The provider. Wraps six independent createMockDataset handles
// behind a `get(table)` seam and layers a BroadcastChannel fan-out
// on top of `apply`. Same shape as kanban's createKanbanProvider —
// only the table list changes.
// ---------------------------------------------------------------------------
const CHANNEL_NAME = "wasmos-chat-sync";

function mintOriginId() {
    const rand = Math.random().toString(36).slice(2, 10);
    const time = Date.now().toString(36);
    return `${rand}-${time}`;
}

export function createChatProvider({ users, channels, channelMembers, messages, channel }) {
    const originId = mintOriginId();

    const handles = {
        users: createMockDataset({
            tableName: "users",
            columns: COLS_USERS,
            rows: users.map(userRow),
        }),
        channels: createMockDataset({
            tableName: "channels",
            columns: COLS_CHANNELS,
            rows: channels.map(channelRow),
        }),
        channel_members: createMockDataset({
            tableName: "channel_members",
            columns: COLS_CHANNEL_MEMBERS,
            rows: channelMembers.map(channelMemberRow),
        }),
        messages: createMockDataset({
            tableName: "messages",
            columns: COLS_MESSAGES,
            rows: messages.map(messageRow),
        }),
        presence: createMockDataset({
            tableName: "presence",
            columns: COLS_PRESENCE,
            rows: [],
        }),
        typing: createMockDataset({
            tableName: "typing",
            columns: COLS_TYPING,
            rows: [],
        }),
    };

    // ---------- BroadcastChannel transport ---------------------------
    // Falls back to a no-op transport when BroadcastChannel is absent
    // (SSR / a locked-down iframe / tests that don't inject one). The
    // demo still works single-tab in that case.
    const transport = pickTransport(channel);

    transport.subscribe((payload) => {
        if (!payload || typeof payload !== "object") return;
        if (payload.originId === originId) return; // our own echo — drop.
        if (payload.kind !== "apply") return;
        const spec = payload.spec;
        if (!spec || typeof spec.table !== "string") return;
        const handle = handles[spec.table];
        if (!handle) return;
        // Apply the incoming mutation locally. The mock provider's
        // fan-out emits a delta to every local subscription, which
        // is exactly how the receiving tab's UI re-renders without
        // any bespoke redraw path.
        void handle.dataset.apply(spec).catch((err) => {
            // Log but don't crash — a peer might have raced with a
            // conflicting local write. The one-tab-wins race is
            // acceptable in a demo; a production provider would
            // need a real conflict-resolution story.
            console.warn("[chat] remote apply failed", err);
        });
    });

    // ---------- Wrap `apply` on each handle so writes broadcast ------
    // Every local mutation gets tagged with our originId and shipped
    // to the transport. Reads (query / subscribe) never broadcast.
    for (const [table, handle] of Object.entries(handles)) {
        const innerApply = handle.dataset.apply.bind(handle.dataset);
        handle.dataset.apply = async (spec) => {
            const result = await innerApply(spec);
            transport.publish({
                kind: "apply",
                originId,
                spec,
            });
            return result;
        };
        void table;
    }

    return {
        originId,
        get(table) {
            const h = handles[table];
            if (!h) throw new Error(`chat provider: unknown table ${JSON.stringify(table)}`);
            return h.dataset;
        },
        snapshot(table) {
            const h = handles[table];
            if (!h) throw new Error(`chat provider: unknown table ${JSON.stringify(table)}`);
            return h.mutate.snapshot();
        },
        dispose() {
            transport.close();
        },
    };
}

// ---------------------------------------------------------------------------
// ApplySpec builders — the mutations the demo issues. Each is a
// named helper so a reviewer can diff the JS against the
// docs/vela-phase-3-chat.md "Data model" section.
// ---------------------------------------------------------------------------
export function buildMessageInsertSpec({ id, channelId, authorId, body, nowMs = Date.now() }) {
    return {
        table: "messages",
        op: {
            tag: "insert",
            val: {
                rows: [
                    row(
                        str(id),
                        str(channelId),
                        str(authorId),
                        str(body),
                        tsc(nowMs),
                    ),
                ],
            },
        },
    };
}

export function buildPresenceUpsertSpec({ userId, nowMs = Date.now() }) {
    return {
        table: "presence",
        op: {
            tag: "upsert",
            val: {
                rows: [row(str(userId), tsc(nowMs))],
                keyColumns: ["user_id"],
            },
        },
    };
}

export function buildTypingUpsertSpec({ userId, channelId, nowMs = Date.now() }) {
    return {
        table: "typing",
        op: {
            tag: "upsert",
            val: {
                rows: [row(str(userId), str(channelId), tsc(nowMs))],
                keyColumns: ["user_id", "channel_id"],
            },
        },
    };
}

// ---------------------------------------------------------------------------
// Transport factory — mirrors the shape @vela/reactive/cross-doc uses
// but kept independent (the wire unit is an ApplySpec, not a cell
// value). Same pattern kanban's provider uses.
// ---------------------------------------------------------------------------
function pickTransport(injected) {
    if (injected) return bcTransport(injected);
    if (typeof BroadcastChannel !== "undefined") {
        try {
            return bcTransport(new BroadcastChannel(CHANNEL_NAME));
        } catch {
            // Some sandboxes throw on `new BroadcastChannel`. Degrade
            // silently — single-tab still works.
        }
    }
    return noopTransport();
}

function bcTransport(channel) {
    let externalListener = null;
    const handler = (ev) => {
        if (!externalListener) return;
        externalListener(ev.data);
    };
    channel.addEventListener("message", handler);
    return {
        publish(payload) {
            channel.postMessage(payload);
        },
        subscribe(listener) {
            externalListener = listener;
        },
        close() {
            channel.removeEventListener("message", handler);
            externalListener = null;
            try {
                channel.close();
            } catch {
                // Already closed — dispose is idempotent.
            }
        },
    };
}

function noopTransport() {
    return {
        publish() {},
        subscribe() {},
        close() {},
    };
}

// ---------------------------------------------------------------------------
// Seed loader — Vite transforms `.json` imports into ES modules.
// ---------------------------------------------------------------------------
export async function loadChatSeed() {
    const [users, channels, channelMembers, messages] = await Promise.all([
        import("../seed/users.json").then((m) => m.default),
        import("../seed/channels.json").then((m) => m.default),
        import("../seed/channel-members.json").then((m) => m.default),
        import("../seed/messages.json").then((m) => m.default),
    ]);
    return { users, channels, channelMembers, messages };
}

// Re-export the ergonomic write-wrappers from @wasmos/dataset so the
// main module has one place to import from.
export { deleteRows, insert, update, upsert };
