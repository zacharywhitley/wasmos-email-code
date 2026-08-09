// examples/vela-kanban — the Phase-3 kanban demo's entry point.
//
// Composes:
//   - @wasmos/dataset          — the write-side dataset that persists
//                                 card moves (mock provider in-memory
//                                 with BroadcastChannel fan-out for
//                                 cross-tab sync).
//   - @vela/router             — one route (/boards/:boardId) that
//                                 the URL binds to.
//   - fake AuthRuntime          — three hardcoded users (alice/member,
//                                 bob/member, carol/admin) satisfying
//                                 the same `{ getPrincipal, subscribe }`
//                                 shape @vela/auth-reactive accepts.
//                                 A swap-in to @vela/identity-local +
//                                 @wasmos/auth is a caller-side change
//                                 (see README).
//   - policy check              — the per-column drop rule from
//                                 policy/kanban.policy. Hard-coded in
//                                 JS below with a TODO pointing at the
//                                 .policy file as source of truth.
//
// See docs/vela-phase-3-kanban.md for the plan doc.

import { subscribeWithCallbacks } from "@wasmos/dataset";
import { Router, installBrowserHistory } from "@vela/router";
import { createInMemoryNotifications } from "@wasmos/notifications";
import {
    notificationCell,
    resetUnreadCount,
    unreadCountCell,
} from "@wasmos/notifications/reactive-adapter";
import {
    buildCardMoveSpec,
    createKanbanProvider,
    loadKanbanSeed,
    readCardRow,
    readColumnRow,
    readUserRow,
} from "./demo-data.mjs";

const statusEl = document.getElementById("status");
const boardEl = document.getElementById("board");
const toastEl = document.getElementById("toast");
const badgePrincipal = document.getElementById("badge-principal");
const badgeRole = document.getElementById("badge-role");
const notifBellEl = document.getElementById("notif-bell");
const notifBadgeEl = document.getElementById("notif-badge");
const notifPanelEl = document.getElementById("notif-panel");
const notifListEl = document.getElementById("notif-list");

function setStatus(msg) {
    if (statusEl) statusEl.textContent = msg;
}

// ---------------------------------------------------------------------------
// Fake AuthRuntime — same `{ getPrincipal, subscribe }` shape
// @vela/auth-reactive's `AuthRuntime` interface accepts. A production
// deployment swaps this for `createLocalProvider()` + `installAuth`.
// ---------------------------------------------------------------------------
function principalFor(user) {
    if (!user) return null;
    return {
        id: user.id,
        kind: { tag: "human-user" },
        issuer: "vela:kanban-demo",
        claims: [
            { uri: "https://schemas.vela.dev/role", value: user.role },
        ],
    };
}

function roleOf(principal) {
    if (!principal) return "";
    const claim = principal.claims?.find(
        (c) => c.uri === "https://schemas.vela.dev/role",
    );
    return claim?.value ?? "";
}

function makeAuthRuntime() {
    let principal = null;
    const listeners = new Set();
    return {
        getPrincipal() {
            return principal ?? undefined;
        },
        subscribe(listener) {
            listeners.add(listener);
            return () => listeners.delete(listener);
        },
        _setPrincipal(next) {
            principal = next;
            for (const l of listeners) l();
        },
    };
}
const authRuntime = makeAuthRuntime();

function renderAuthBadge() {
    const p = authRuntime.getPrincipal();
    badgePrincipal.textContent = p?.id ?? "(anonymous)";
    badgeRole.textContent = roleOf(p) || "no role";
    // Re-render the board too — column drop-targets are role-gated.
    scheduleRender();
    // Re-target the notifications badge at the new principal.
    attachNotifCells(p?.id);
    closeNotifPanel();
}
authRuntime.subscribe(renderAuthBadge);

// ---------------------------------------------------------------------------
// Policy check — hardcoded to match policy/kanban.policy. When a JS-
// side wasmos-policy runtime lands, replace this with a compiled
// authorization-record consultation. Until then, this JS mirror IS
// the enforcement seam; the .policy file is the human-readable
// source of truth that a reviewer diffs against this function.
//
// TODO(vela-phase-3-kanban): swap this hand-authored evaluation for
// a `@vela/policy` compiled-record consumer once the JS-side policy
// runtime lands. See policy/kanban.policy for the source of truth.
// ---------------------------------------------------------------------------
function evaluateCardMove({ principal, targetColumnId }) {
    const role = roleOf(principal);
    // `allow card.move(card) if action.target_column != "in-review"
    //    or principal.role == "admin"`
    if (targetColumnId !== "in-review") return { allowed: true };
    if (role === "admin") return { allowed: true };
    return {
        allowed: false,
        reason: "You need admin permission to move cards into In Review",
    };
}

// ---------------------------------------------------------------------------
// Toast — one at a time, auto-dismiss.
// ---------------------------------------------------------------------------
let toastTimer = null;
function showToast(text, { durationMs = 3200 } = {}) {
    if (toastTimer) clearTimeout(toastTimer);
    toastEl.textContent = text;
    toastEl.setAttribute("data-visible", "true");
    toastTimer = setTimeout(() => {
        toastEl.removeAttribute("data-visible");
        toastEl.textContent = "";
        toastTimer = null;
    }, durationMs);
}

// ---------------------------------------------------------------------------
// Boot: router, provider, subscriptions.
// ---------------------------------------------------------------------------
const { history } = installBrowserHistory();
const router = new Router({
    history,
    routes: [
        { pattern: "/" },
        { pattern: "/boards/:boardId" },
    ],
});
// Land on the demo board by default.
router.navigate("/boards/engineering-q3", { replace: true });

const seed = await loadKanbanSeed();
const provider = createKanbanProvider(seed);

// ---------------------------------------------------------------------------
// Notifications — @wasmos/notifications wired for card-moved events. On
// a successful drop, the card's `assigned_to` receives a directed
// notification unless they moved the card themselves. Cross-tab
// BroadcastChannel so a move in tab A (alice) appears in tab B (bob) —
// the same origin, a different signed-in principal — without a page
// refresh. The header bell + dropdown are powered by the reactive-adapter.
// ---------------------------------------------------------------------------
const notifications = createInMemoryNotifications({
    enableCrossTab: true,
    channelName: "wasmos-vela-kanban-notifications",
});

// `var` on notifCells — same TDZ-hoist rationale as renderQueued above:
// the attachNotifCells / renderNotifBadge helpers are invoked from
// renderAuthBadge before the file's textual bottom is reached.
var notifCells = null;
function attachNotifCells(principalId) {
    if (notifCells) {
        try { notifCells.unsubUnread(); } catch {}
        try { notifCells.unsubLatest(); } catch {}
        try { notifCells.unreadHandle.dispose(); } catch {}
        try { notifCells.latestHandle.dispose(); } catch {}
        notifCells = null;
    }
    if (!principalId) {
        renderNotifBadge(0);
        return;
    }
    const unreadHandle = unreadCountCell(notifications, principalId);
    const latestHandle = notificationCell(notifications, principalId);
    const unsubUnread = unreadHandle.subscribe(() => {
        renderNotifBadge(unreadHandle.get());
    });
    const unsubLatest = latestHandle.subscribe(() => {
        if (notifPanelEl?.dataset.open === "true") void renderNotifList(principalId);
    });
    notifCells = { unreadHandle, latestHandle, unsubUnread, unsubLatest, principalId };
    renderNotifBadge(unreadHandle.get());
}

function renderNotifBadge(n) {
    if (!notifBadgeEl) return;
    notifBadgeEl.textContent = n > 99 ? "99+" : String(n);
    notifBadgeEl.dataset.count = String(n);
}

async function renderNotifList(principalId) {
    if (!notifListEl) return;
    notifListEl.textContent = "";
    if (!principalId) {
        const empty = document.createElement("p");
        empty.className = "notif-empty";
        empty.textContent = "Sign in to see notifications.";
        notifListEl.appendChild(empty);
        return;
    }
    const rows = await notifications.listNotifications(principalId, {
        onlyUnread: false,
        limit: 20,
        sinceMs: undefined,
    });
    if (rows.length === 0) {
        const empty = document.createElement("p");
        empty.className = "notif-empty";
        empty.textContent = "No card-moved pings yet.";
        notifListEl.appendChild(empty);
        return;
    }
    rows.reverse();
    for (const n of rows) {
        notifListEl.appendChild(renderNotifRow(n, principalId));
    }
}

function renderNotifRow(n, principalId) {
    const row = document.createElement("article");
    row.className = "notif-row" + (n.read ? "" : " unread");
    row.dataset.testid = `notif-${n.id}`;

    const title = document.createElement("div");
    title.className = "notif-title";
    title.textContent = n.title;
    row.appendChild(title);

    if (n.body) {
        const body = document.createElement("div");
        body.className = "notif-body";
        body.textContent = n.body;
        row.appendChild(body);
    }

    const meta = document.createElement("div");
    meta.className = "notif-meta";
    const ts = new Date(Number(n.createdAtMs));
    meta.textContent = `${n.source} · ${ts.toISOString().slice(11, 19)}`;
    row.appendChild(meta);

    if (n.actionUrl) {
        const actions = document.createElement("div");
        actions.className = "notif-actions";
        const link = document.createElement("a");
        link.href = n.actionUrl;
        link.dataset.testid = `notif-action-${n.id}`;
        link.textContent = "View card";
        link.addEventListener("click", async (ev) => {
            ev.preventDefault();
            try { await notifications.markRead(n.id); } catch {}
            await resetUnreadCount(notifications, principalId);
            closeNotifPanel();
        });
        actions.appendChild(link);
        row.appendChild(actions);
    }
    return row;
}

function openNotifPanel() {
    if (!notifPanelEl) return;
    notifPanelEl.dataset.open = "true";
    notifBellEl?.setAttribute("aria-expanded", "true");
    void renderNotifList(authRuntime.getPrincipal()?.id);
}
function closeNotifPanel() {
    if (!notifPanelEl) return;
    notifPanelEl.dataset.open = "false";
    notifBellEl?.setAttribute("aria-expanded", "false");
}
function toggleNotifPanel() {
    if (!notifPanelEl) return;
    if (notifPanelEl.dataset.open === "true") closeNotifPanel();
    else openNotifPanel();
}
notifBellEl?.addEventListener("click", async () => {
    toggleNotifPanel();
    const principalId = authRuntime.getPrincipal()?.id;
    if (notifPanelEl?.dataset.open === "true" && principalId) {
        await notifications.markAllRead(principalId);
        await resetUnreadCount(notifications, principalId);
    }
});
document.addEventListener("click", (ev) => {
    if (notifPanelEl?.dataset.open !== "true") return;
    if (notifBellEl?.contains(ev.target)) return;
    if (notifPanelEl.contains(ev.target)) return;
    closeNotifPanel();
});

// Local mirrors of the tables — updated by the subscribe callbacks
// below. The render function reads exclusively from these mirrors so
// there's no async work in the render path.
//
// `var` on renderQueued + currentDragCardId — not stylistic, load-
// bearing. Both are read from subscribe callbacks that fire during
// the module's top-level init (subscribeWithCallbacks spawns an
// async pull loop; the loop reads the initial buffered update and
// invokes onInitial while a later `await` in this module is still
// pending). A `let` at the same lexical position would be in TDZ
// when the callback fires. Function declarations below are hoisted
// so scheduleRender / render / handleDrop / evaluateCardMove /
// showToast / formatUpdatedAt / renderCard are all callable from
// callbacks that fire before the file's textual bottom is reached.
var renderQueued = false;
var currentDragCardId = null;
let boardId = "engineering-q3";
const columnsById = new Map(); // id → { id, board_id, title, position }
const cardsById = new Map();   // id → readCardRow shape
const usersById = new Map();

// Users first — the badge + role gate read the roles map.
subscribeWithCallbacks(
    await provider.get("users").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            usersById.clear();
            for (const r of data.rows) {
                const u = readUserRow(r);
                usersById.set(u.id, u);
            }
        },
        onDelta(delta) {
            for (const neg of delta.negative) {
                const u = readUserRow(neg);
                usersById.delete(u.id);
            }
            for (const pos of delta.positive) {
                const u = readUserRow(pos);
                usersById.set(u.id, u);
            }
        },
    },
);

// Columns — the board's chrome.
subscribeWithCallbacks(
    await provider.get("columns").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            columnsById.clear();
            for (const r of data.rows) {
                const c = readColumnRow(r);
                columnsById.set(c.id, c);
            }
            scheduleRender();
        },
        onDelta(delta) {
            for (const neg of delta.negative) {
                const c = readColumnRow(neg);
                columnsById.delete(c.id);
            }
            for (const pos of delta.positive) {
                const c = readColumnRow(pos);
                columnsById.set(c.id, c);
            }
            scheduleRender();
        },
    },
);

// Cards — the board's content. Every mutation flows through here,
// including cross-tab BroadcastChannel-fanned mutations from peer
// tabs. The demo depends on this being the ONLY path that mutates
// `cardsById` — the drag-drop handler dispatches through the dataset
// and lets the resulting delta re-render.
subscribeWithCallbacks(
    await provider.get("cards").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            cardsById.clear();
            for (const r of data.rows) {
                const c = readCardRow(r);
                cardsById.set(c.id, c);
            }
            scheduleRender();
        },
        onDelta(delta) {
            // The DBSP-shape delta emits an UPDATE as a paired
            // negative (pre-mutation row) + positive (post-mutation
            // row). We collect the positives first — the same card
            // id appearing in both halves is treated as an update.
            const positiveIds = new Set(delta.positive.map((p) => readCardRow(p).id));
            for (const neg of delta.negative) {
                const c = readCardRow(neg);
                if (!positiveIds.has(c.id)) {
                    cardsById.delete(c.id);
                }
            }
            for (const pos of delta.positive) {
                const c = readCardRow(pos);
                cardsById.set(c.id, c);
            }
            scheduleRender();
        },
    },
);

// ---------------------------------------------------------------------------
// Render — pure function over the mirrored state. Rebuilds the board
// element on every render (kanban is small; incremental DOM diffing
// isn't worth the machinery for ~12 cards).
// ---------------------------------------------------------------------------
function scheduleRender() {
    if (renderQueued) return;
    renderQueued = true;
    queueMicrotask(() => {
        renderQueued = false;
        render();
    });
}

function render() {
    boardEl.textContent = "";

    // Columns for this board, sorted by position.
    const cols = Array.from(columnsById.values())
        .filter((c) => c.board_id === boardId)
        .sort((a, b) => a.position - b.position);

    for (const col of cols) {
        const colEl = document.createElement("div");
        colEl.className = "kanban-column";
        colEl.dataset.columnId = col.id;
        colEl.dataset.testid = `column-${col.id}`;
        if (col.id === "in-review") {
            colEl.dataset.adminOnly = "true";
        }

        const header = document.createElement("div");
        header.className = "kanban-column-header";
        const title = document.createElement("span");
        title.textContent = col.title;
        header.appendChild(title);
        const count = document.createElement("span");
        count.className = "kanban-column-count";
        header.appendChild(count);
        colEl.appendChild(header);

        const cardsList = document.createElement("div");
        cardsList.className = "kanban-cards";
        colEl.appendChild(cardsList);

        const colCards = Array.from(cardsById.values())
            .filter((c) => c.column_id === col.id)
            .sort((a, b) => a.position - b.position);
        count.textContent = String(colCards.length);

        for (const card of colCards) {
            cardsList.appendChild(renderCard(card));
        }

        // Drop-target wiring — the drop handler consults the policy
        // check before dispatching the write.
        colEl.addEventListener("dragover", (ev) => {
            if (!currentDragCardId) return;
            ev.preventDefault();
            colEl.dataset.dropTarget = "true";
        });
        colEl.addEventListener("dragleave", (ev) => {
            // Only clear when leaving the column entirely — dragleave
            // fires on every child; check the relatedTarget.
            if (colEl.contains(ev.relatedTarget)) return;
            delete colEl.dataset.dropTarget;
        });
        colEl.addEventListener("drop", (ev) => {
            ev.preventDefault();
            delete colEl.dataset.dropTarget;
            const cardId = ev.dataTransfer?.getData("text/x-kanban-card-id")
                ?? currentDragCardId;
            if (!cardId) return;
            handleDrop({ cardId, targetColumnId: col.id });
        });

        boardEl.appendChild(colEl);
    }
}

function renderCard(card) {
    const el = document.createElement("div");
    el.className = "kanban-card";
    el.draggable = true;
    el.dataset.cardId = card.id;
    el.dataset.testid = `card-${card.id}`;

    const title = document.createElement("div");
    title.className = "kanban-card-title";
    title.textContent = card.title;
    el.appendChild(title);

    if (card.description) {
        const desc = document.createElement("div");
        desc.className = "kanban-card-description";
        desc.textContent = card.description;
        el.appendChild(desc);
    }

    const meta = document.createElement("div");
    meta.className = "kanban-card-meta";
    const who = document.createElement("span");
    const assignee = usersById.get(card.assigned_to);
    who.textContent = assignee?.display_name ?? card.assigned_to ?? "";
    const when = document.createElement("span");
    when.textContent = formatUpdatedAt(card.updated_at);
    meta.appendChild(who);
    meta.appendChild(when);
    el.appendChild(meta);

    el.addEventListener("dragstart", (ev) => {
        currentDragCardId = card.id;
        el.dataset.dragging = "true";
        try {
            ev.dataTransfer?.setData("text/x-kanban-card-id", card.id);
        } catch {
            // Some browsers refuse the custom MIME type — fall back
            // to the currentDragCardId module-scope variable.
        }
        if (ev.dataTransfer) ev.dataTransfer.effectAllowed = "move";
    });
    el.addEventListener("dragend", () => {
        currentDragCardId = null;
        delete el.dataset.dragging;
    });

    return el;
}

function formatUpdatedAt(ms) {
    if (!Number.isFinite(ms)) return "";
    const d = new Date(ms);
    // "MM/DD HH:MM" — short enough for the card footer without
    // pulling a full localization stack.
    return `${(d.getMonth() + 1).toString().padStart(2, "0")}/${d.getDate().toString().padStart(2, "0")} ${d.getHours().toString().padStart(2, "0")}:${d.getMinutes().toString().padStart(2, "0")}`;
}

// ---------------------------------------------------------------------------
// Drop handler — the mutation seam. `currentDragCardId` is declared
// above with `var` (module init ordering; see comment there).
// ---------------------------------------------------------------------------

async function handleDrop({ cardId, targetColumnId }) {
    const card = cardsById.get(cardId);
    if (!card) return;
    if (card.column_id === targetColumnId) return; // no-op drop into origin
    const principal = authRuntime.getPrincipal();

    // Policy check — see evaluateCardMove for the rule shape.
    const decision = evaluateCardMove({ principal, targetColumnId });
    if (!decision.allowed) {
        showToast(decision.reason);
        // Card stays put — no mutation issued. The board doesn't
        // need to re-render because our local state was never
        // touched; the DOM already shows the card in its origin
        // column.
        return;
    }

    // Capture the source column BEFORE the mutation lands so the
    // notification body can render the "from → to" narrative.
    const srcColumn = columnsById.get(card.column_id);
    const dstColumn = columnsById.get(targetColumnId);

    // Compute the drop position — end of the target column's card
    // list. Positions are sparse integers; picking `maxPos + 1`
    // avoids re-numbering neighbors.
    const targetCards = Array.from(cardsById.values())
        .filter((c) => c.column_id === targetColumnId)
        .sort((a, b) => a.position - b.position);
    const nextPosition = targetCards.length === 0
        ? 0
        : (targetCards[targetCards.length - 1].position + 1);

    const spec = buildCardMoveSpec({
        cardId,
        columnId: targetColumnId,
        position: nextPosition,
        principalId: principal?.id ?? "",
        nowMs: Date.now(),
    });

    try {
        await provider.get("cards").apply(spec);
        // The subscribe callback re-renders on the delta. Nothing
        // more to do here — writes and cross-tab-mirrored writes
        // travel the same code path (the D-018 write-side invariant
        // this demo exercises for real).
        // Post a ping to the card's assignee unless they're the one
        // doing the moving (self-pings are noise). Fire-and-forget —
        // a notification failure should never abort a successful move.
        void postCardMovedNotification({
            card,
            srcColumn,
            dstColumn,
            principal,
        }).catch((err) => {
            console.warn("[kanban] card-moved notification failed", err);
        });
    } catch (err) {
        console.error("[kanban] card move failed", err);
        showToast(`Move failed: ${err?.message ?? String(err)}`);
    }
}

// Post a card-moved notification targeting the card's assignee. Skips
// self (the person moving) and no-op if the card is unassigned. Board
// id is hard-coded to the demo's single board in the action-url.
async function postCardMovedNotification({ card, srcColumn, dstColumn, principal }) {
    if (!card.assigned_to) return; // no target
    if (principal && card.assigned_to === principal.id) return; // self
    const moverLabel = principal
        ? (usersById.get(principal.id)?.display_name ?? principal.id)
        : "someone";
    const srcTitle = srcColumn?.title ?? card.column_id;
    const dstTitle = dstColumn?.title ?? dstColumn?.id ?? "another column";
    return notifications.post({
        severity: "info",
        title: `Card moved: ${card.title}`,
        body: `${card.title} moved from ${srcTitle} to ${dstTitle} by ${moverLabel}`,
        source: "kanban",
        targetPrincipal: card.assigned_to,
        actionUrl: `/boards/${boardId}?card=${card.id}`,
    });
}

// ---------------------------------------------------------------------------
// Auth buttons — flip the fake runtime. Every flip re-renders the
// board because the policy check reads through the principal on the
// next drop, but the visual "admin-only" column marker also depends
// on role (via renderAuthBadge → scheduleRender).
// ---------------------------------------------------------------------------
function usersFromSeed() {
    // Read from the mirrored users table; the seed IS the users
    // table but we want to stay honest to the "the dataset is the
    // source of truth" story.
    return {
        alice: { id: "alice", role: usersById.get("alice")?.role ?? "member" },
        bob: { id: "bob", role: usersById.get("bob")?.role ?? "member" },
        carol: { id: "carol", role: usersById.get("carol")?.role ?? "admin" },
    };
}

document.getElementById("login-alice").addEventListener("click", () => {
    authRuntime._setPrincipal(principalFor(usersFromSeed().alice));
});
document.getElementById("login-bob").addEventListener("click", () => {
    authRuntime._setPrincipal(principalFor(usersFromSeed().bob));
});
document.getElementById("login-carol").addEventListener("click", () => {
    authRuntime._setPrincipal(principalFor(usersFromSeed().carol));
});
document.getElementById("logout").addEventListener("click", () => {
    authRuntime._setPrincipal(null);
});

// Default sign-in — the demo lands as alice (member) so the "In
// Review is admin-only" flow is immediately visible on a first drop.
authRuntime._setPrincipal(principalFor({ id: "alice", role: "member" }));

// ---------------------------------------------------------------------------
// Playwright hook — spec drives principal + inspects state without
// simulating DOM interactions where it doesn't need to.
// ---------------------------------------------------------------------------
window.__velaKanban = {
    authRuntime,
    router,
    provider,
    notifications,
    principalFor,
    handleDrop,
    evaluateCardMove,
    getCardById(id) {
        return cardsById.get(id);
    },
    getAllCards() {
        return Array.from(cardsById.values());
    },
    getUsers() {
        return Array.from(usersById.values());
    },
};

setStatus("ready");
document.documentElement.setAttribute("data-vela-kanban-ready", "");
