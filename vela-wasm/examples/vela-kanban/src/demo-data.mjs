// examples/vela-kanban/src/demo-data.mjs
//
// The kanban demo's dataset provider. Serves the boards / columns /
// cards / users tables via one `createMockDataset` handle per table
// (four handles behind one `resolve(table)` seam). Every mutation
// flowing through `dataset.apply` fans the resulting delta through a
// BroadcastChannel keyed on `wasmos-kanban-sync` so peer tabs mirror
// the change.
//
// The cross-tab fan-out shape:
//
//   Tab A: user drops card
//     → dataset.update("cards", {column_id, position, ...}, {where: id})
//     → mock provider mutates local state + emits delta locally
//     → mock provider ALSO postMessage's the mutation to the channel
//   Tab B: receives channel message
//     → applies the same ApplySpec to its own dataset
//     → local mutation emits its own delta, which flows to Tab B's
//       board renderer via `subscribeWithCallbacks`
//
// The channel payload carries an `originId` so a tab does NOT re-echo
// mutations it received (same anti-loop shape the shipped @vela/
// reactive cross-doc transport uses).

import { createMockDataset } from "@wasmos/dataset/mock";
import { deleteRows, insert, update, upsert } from "@wasmos/dataset";

// ---------------------------------------------------------------------------
// Cell helpers — wire shape @wasmos/dataset consumes for rows +
// parameter binds. `createMockDataset` accepts JSON-friendly Row
// arrays with `{ cells: [...] }` shape; every cell carries a
// discriminant tag matching the WIT `cell` variant.
// ---------------------------------------------------------------------------
const str = (val) => ({ tag: "string-cell", val });
const num = (val) => ({ tag: "number-cell", val });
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
// Column schemas — kept in sync with docs/vela-phase-3-kanban.md
// §"Data model". Column order matters — the `apply` / `subscribe`
// callers index cells by position (via the column-name lookup baked
// into createMockDataset's UPDATE / UPSERT handling).
// ---------------------------------------------------------------------------
const COLS_BOARDS = [
    { name: "id", type: { tag: "string-type" } },
    { name: "title", type: { tag: "string-type" } },
];
const COLS_COLUMNS = [
    { name: "id", type: { tag: "string-type" } },
    { name: "board_id", type: { tag: "string-type" } },
    { name: "title", type: { tag: "string-type" } },
    { name: "position", type: { tag: "number-type" } },
];
const COLS_CARDS = [
    { name: "id", type: { tag: "string-type" } },
    { name: "column_id", type: { tag: "string-type" } },
    { name: "title", type: { tag: "string-type" } },
    { name: "description", type: { tag: "string-type" } },
    { name: "position", type: { tag: "number-type" } },
    { name: "assigned_to", type: { tag: "string-type" } },
    { name: "updated_at", type: { tag: "temporal-type" } },
    { name: "updated_by", type: { tag: "string-type" } },
];
const COLS_USERS = [
    { name: "id", type: { tag: "string-type" } },
    { name: "display_name", type: { tag: "string-type" } },
    { name: "role", type: { tag: "string-type" } },
];

// ---------------------------------------------------------------------------
// Row constructors — lift JSON seed objects into Row shape.
// ---------------------------------------------------------------------------
function boardRow(b) {
    return row(str(b.id), str(b.title));
}
function columnRow(c) {
    return row(str(c.id), str(c.board_id), str(c.title), num(c.position));
}
function cardRow(c) {
    return row(
        str(c.id),
        str(c.column_id),
        str(c.title),
        str(c.description ?? ""),
        num(c.position ?? 0),
        str(c.assigned_to ?? ""),
        tsc(c.updated_at),
        str(c.updated_by ?? ""),
    );
}
function userRow(u) {
    return row(str(u.id), str(u.display_name), str(u.role));
}

// ---------------------------------------------------------------------------
// Row reader — turn a Row back into a JS-friendly object. The board
// renderer consumes these; keeping the reader here means the render
// side never touches raw cell tags.
// ---------------------------------------------------------------------------
export function readCardRow(r) {
    const [id, columnId, title, description, position, assignedTo, updatedAt, updatedBy] = r.cells;
    return {
        id: id.val,
        column_id: columnId.val,
        title: title.val,
        description: description.val,
        position: position.val,
        assigned_to: assignedTo.val,
        updated_at: Number(updatedAt.val),
        updated_by: updatedBy.val,
    };
}
export function readColumnRow(r) {
    const [id, boardId, title, position] = r.cells;
    return {
        id: id.val,
        board_id: boardId.val,
        title: title.val,
        position: position.val,
    };
}
export function readUserRow(r) {
    const [id, displayName, role] = r.cells;
    return {
        id: id.val,
        display_name: displayName.val,
        role: role.val,
    };
}

// ---------------------------------------------------------------------------
// ApplySpec builder for `card.move` — the one mutation the drag-drop
// UI actually issues. Isolated as a named helper so both the local
// drop handler AND the cross-tab receiver call the same shape.
// ---------------------------------------------------------------------------
export function buildCardMoveSpec({ cardId, columnId, position, principalId, nowMs = Date.now() }) {
    return {
        table: "cards",
        op: {
            tag: "update",
            val: {
                set: [
                    { name: "column_id", value: { tag: "string-value", val: columnId } },
                    { name: "position", value: { tag: "number-value", val: position } },
                    { name: "updated_by", value: { tag: "string-value", val: principalId ?? "" } },
                    { name: "updated_at", value: { tag: "temporal-value", val: BigInt(nowMs) } },
                ],
                where: {
                    sql: `id = '${cardId.replace(/'/g, "''")}'`,
                    parameters: { tag: "positional", val: [] },
                },
            },
        },
    };
}

// ---------------------------------------------------------------------------
// The provider. Wraps four independent createMockDataset handles
// (one per table) and layers a BroadcastChannel fan-out on top of
// `apply`. Consumers see a small surface:
//
//   provider.get(table) → Dataset            (subscribe + query + apply)
//   provider.applyRemote(spec)               (re-apply an incoming mutation)
//   provider.dispose()
// ---------------------------------------------------------------------------
const CHANNEL_NAME = "wasmos-kanban-sync";

function mintOriginId() {
    const rand = Math.random().toString(36).slice(2, 10);
    const time = Date.now().toString(36);
    return `${rand}-${time}`;
}

export function createKanbanProvider({ boards, columns, cards, users, channel }) {
    const originId = mintOriginId();

    const handles = {
        boards: createMockDataset({
            tableName: "boards",
            columns: COLS_BOARDS,
            rows: boards.map(boardRow),
        }),
        columns: createMockDataset({
            tableName: "columns",
            columns: COLS_COLUMNS,
            rows: columns.map(columnRow),
        }),
        cards: createMockDataset({
            tableName: "cards",
            columns: COLS_CARDS,
            rows: cards.map(cardRow),
        }),
        users: createMockDataset({
            tableName: "users",
            columns: COLS_USERS,
            rows: users.map(userRow),
        }),
    };

    // ---------- BroadcastChannel transport -----------------------------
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
        // fan-out will emit a delta to every local subscription,
        // which is exactly how the receiving tab's board re-renders
        // without any bespoke redraw path.
        void handle.dataset.apply(spec).catch((err) => {
            // Log but don't crash — a peer might have raced with a
            // conflicting local write. The one-tab-wins race is
            // acceptable in a demo; a production provider would need
            // a real conflict-resolution story (CRDT, last-writer-
            // wins with a hybrid logical clock, etc.).
            console.warn("[kanban] remote apply failed", err);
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
        // Silence the unused-var lint on `table` — kept in the loop
        // so a future refactor can add per-table filters trivially.
        void table;
    }

    return {
        originId,
        get(table) {
            const h = handles[table];
            if (!h) throw new Error(`kanban provider: unknown table ${JSON.stringify(table)}`);
            return h.dataset;
        },
        snapshot(table) {
            const h = handles[table];
            if (!h) throw new Error(`kanban provider: unknown table ${JSON.stringify(table)}`);
            return h.mutate.snapshot();
        },
        dispose() {
            transport.close();
        },
    };
}

// ---------------------------------------------------------------------------
// Transport factory — mirrors the shape @vela/reactive/cross-doc uses
// but kept independent (kanban's payload isn't a cell value, so the
// cross-doc handle isn't a perfect fit — the ApplySpec is the wire
// unit here).
// ---------------------------------------------------------------------------
function pickTransport(injected) {
    if (injected) return bcTransport(injected);
    if (typeof BroadcastChannel !== "undefined") {
        try {
            return bcTransport(new BroadcastChannel(CHANNEL_NAME));
        } catch {
            // Some sandboxes (opaque origins, disabled storage
            // partition) throw on `new BroadcastChannel`. Degrade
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
export async function loadKanbanSeed() {
    const [boards, columns, cards, users] = await Promise.all([
        import("../seed/boards.json").then((m) => m.default),
        import("../seed/columns.json").then((m) => m.default),
        import("../seed/cards.json").then((m) => m.default),
        import("../seed/users.json").then((m) => m.default),
    ]);
    return { boards, columns, cards, users };
}

// Re-export the ergonomic write-wrappers from @wasmos/dataset so the
// board module has one place to import from. Keeps the runtime code
// clean of the two-package split.
export { deleteRows, insert, update, upsert };
