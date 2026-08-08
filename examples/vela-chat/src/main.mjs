// examples/vela-chat — the Phase-3 chat demo's entry point.
//
// Composes:
//   - @wasmos/dataset          — the write-side dataset that persists
//                                 messages / presence / typing (mock
//                                 provider in-memory with
//                                 BroadcastChannel fan-out for cross-
//                                 tab sync).
//   - @vela/reactive/event-input — `eventCell` for the compose
//                                 textarea's typing indicator.
//   - @vela/router             — one pattern (/channels/:channelId)
//                                 that the URL binds to; refresh
//                                 preserves the current channel.
//   - fake AuthRuntime          — three hardcoded users (alice/member,
//                                 bob/member, carol/admin) satisfying
//                                 the same `{ getPrincipal, subscribe }`
//                                 shape @vela/auth-reactive accepts.
//   - policy check              — the membership + admin-only rules
//                                 from policy/chat.policy. Hard-coded
//                                 in JS below with a TODO pointing at
//                                 the .policy file as source of truth.
//
// See docs/vela-phase-3-chat.md for the plan doc.

import { subscribeWithCallbacks } from "@wasmos/dataset";
import { Router, installBrowserHistory } from "@vela/router";
import { eventCell } from "@vela/reactive/event-input";
import {
    buildMessageInsertSpec,
    buildPresenceUpsertSpec,
    buildTypingUpsertSpec,
    createChatProvider,
    loadChatSeed,
    readChannelMemberRow,
    readChannelRow,
    readMessageRow,
    readPresenceRow,
    readTypingRow,
    readUserRow,
} from "./demo-data.mjs";

const statusEl = document.getElementById("status");
const channelsEl = document.getElementById("channels");
const messagesEl = document.getElementById("messages");
const streamTitleEl = document.getElementById("stream-title");
const composeEl = document.getElementById("compose");
const sendBtn = document.getElementById("send");
const presenceEl = document.getElementById("presence");
const typingEl = document.getElementById("typing");
const toastEl = document.getElementById("toast");
const badgePrincipal = document.getElementById("badge-principal");
const badgeRole = document.getElementById("badge-role");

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
        issuer: "vela:chat-demo",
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
    // The composed views depend on the principal — channel list
    // (which channels are visible), stream (which messages are
    // visible), unread badges (per-channel last-seen). Trigger a
    // full render on principal change.
    scheduleRender();
}
authRuntime.subscribe(renderAuthBadge);

// ---------------------------------------------------------------------------
// Policy check — hardcoded to match policy/chat.policy. When a JS-
// side wasmos-policy runtime lands, replace this with a compiled
// authorization-record consultation. Until then, this JS mirror IS
// the enforcement seam; the .policy file is the human-readable
// source of truth that a reviewer diffs against this function.
//
// TODO(vela-phase-3-chat): swap this hand-authored evaluation for a
// `@vela/policy` compiled-record consumer once the JS-side policy
// runtime lands. See policy/chat.policy for the source of truth.
// ---------------------------------------------------------------------------
function evaluateMessageSend({ principal, targetChannelId, membershipsByUser }) {
    if (!principal) {
        return {
            allowed: false,
            reason: "You need to sign in to send messages.",
        };
    }
    const memberships = membershipsByUser.get(principal.id) ?? new Set();
    // `allow message.send(message) if action.target_channel in
    //     principal.channel_memberships`
    if (memberships.has(targetChannelId)) return { allowed: true };
    return {
        allowed: false,
        reason: `You need to be a member of #${targetChannelId} to send messages there.`,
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
        { pattern: "/channels/:channelId" },
    ],
});
// Land on #general by default when the URL doesn't already carry a
// channel selection.
if (typeof location !== "undefined" && !location.pathname.startsWith("/channels/")) {
    router.navigate("/channels/general", { replace: true });
} else {
    router.navigate(location.pathname + location.search, { replace: true });
}

const seed = await loadChatSeed();
const provider = createChatProvider(seed);

// Mirrors of the tables — updated by the subscribe callbacks. Render
// reads exclusively from these mirrors so there's no async work in
// the render path.
//
// `var` on renderQueued + friends — load-bearing, not stylistic. The
// subscribe callbacks fire during module init (subscribeWithCallbacks
// spawns an async pull loop; the loop reads the initial buffered
// update and invokes onInitial while a later `await` in this module
// is still pending). A `let` at the same lexical position would sit
// in TDZ when the callback fires. Function declarations below are
// hoisted so scheduleRender / render / handleSend / etc. are all
// callable from callbacks that fire before the file's textual bottom
// is reached.
var renderQueued = false;
var currentChannelId = "general";
var lastSentMessageIndex = 0;
const usersById = new Map();
const channelsById = new Map();
const membershipsByUser = new Map(); // user_id → Set<channel_id>
const membershipsByChannel = new Map(); // channel_id → Set<user_id>
const messagesById = new Map();
const presenceByUser = new Map(); // user_id → last_seen ms
const typingByKey = new Map();    // `${user_id}|${channel_id}` → last_typed_at ms
const lastSeenByChannel = new Map(); // channel_id → cursor ms (per-tab per-principal)

// Users — the presence + author-name lookups read this.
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

// Channels — the channel-list chrome reads this.
subscribeWithCallbacks(
    await provider.get("channels").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            channelsById.clear();
            for (const r of data.rows) {
                const c = readChannelRow(r);
                channelsById.set(c.id, c);
            }
            scheduleRender();
        },
        onDelta(delta) {
            for (const neg of delta.negative) {
                const c = readChannelRow(neg);
                channelsById.delete(c.id);
            }
            for (const pos of delta.positive) {
                const c = readChannelRow(pos);
                channelsById.set(c.id, c);
            }
            scheduleRender();
        },
    },
);

// Channel members — the membership check + channel-list filtering
// read this.
subscribeWithCallbacks(
    await provider.get("channel_members").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            membershipsByUser.clear();
            membershipsByChannel.clear();
            for (const r of data.rows) {
                const m = readChannelMemberRow(r);
                addMembership(m.user_id, m.channel_id);
            }
            scheduleRender();
        },
        onDelta(delta) {
            for (const neg of delta.negative) {
                const m = readChannelMemberRow(neg);
                removeMembership(m.user_id, m.channel_id);
            }
            for (const pos of delta.positive) {
                const m = readChannelMemberRow(pos);
                addMembership(m.user_id, m.channel_id);
            }
            scheduleRender();
        },
    },
);

// Messages — the stream + unread-count reactors read this.
subscribeWithCallbacks(
    await provider.get("messages").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            messagesById.clear();
            for (const r of data.rows) {
                const m = readMessageRow(r);
                messagesById.set(m.id, m);
            }
            // Seed the current channel's last-seen cursor to now,
            // so seed rows don't inflate the unread count on boot.
            const now = Date.now();
            for (const c of channelsById.values()) {
                lastSeenByChannel.set(c.id, now);
            }
            scheduleRender({ scrollToBottom: true });
        },
        onDelta(delta) {
            const positiveIds = new Set(delta.positive.map((p) => readMessageRow(p).id));
            for (const neg of delta.negative) {
                const m = readMessageRow(neg);
                if (!positiveIds.has(m.id)) {
                    messagesById.delete(m.id);
                }
            }
            let newestInCurrent = null;
            for (const pos of delta.positive) {
                const m = readMessageRow(pos);
                messagesById.set(m.id, m);
                if (m.channel_id === currentChannelId) {
                    if (!newestInCurrent || m.ts > newestInCurrent.ts) {
                        newestInCurrent = m;
                    }
                }
            }
            // If new content landed in the current channel, advance
            // the local seen-cursor so the unread badge doesn't
            // count messages we're actively looking at.
            if (newestInCurrent) {
                const prev = lastSeenByChannel.get(currentChannelId) ?? 0;
                if (newestInCurrent.ts > prev) {
                    lastSeenByChannel.set(currentChannelId, newestInCurrent.ts);
                }
            }
            scheduleRender({ scrollToBottom: !!newestInCurrent });
        },
    },
);

// Presence — the presence sidebar reads this. Every user's badge
// shows the green dot when their last_seen is < 15s ago.
subscribeWithCallbacks(
    await provider.get("presence").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            presenceByUser.clear();
            for (const r of data.rows) {
                const p = readPresenceRow(r);
                presenceByUser.set(p.user_id, p.last_seen);
            }
            scheduleRender();
        },
        onDelta(delta) {
            // Presence is upsert-shaped — a DBSP update fires as a
            // paired negative+positive on the same user_id. Collect
            // positives first, then treat unpaired negatives as
            // deletes.
            const positiveIds = new Set(delta.positive.map((p) => readPresenceRow(p).user_id));
            for (const neg of delta.negative) {
                const p = readPresenceRow(neg);
                if (!positiveIds.has(p.user_id)) {
                    presenceByUser.delete(p.user_id);
                }
            }
            for (const pos of delta.positive) {
                const p = readPresenceRow(pos);
                presenceByUser.set(p.user_id, p.last_seen);
            }
            scheduleRender();
        },
    },
);

// Typing — the typing sidebar reads this. "Alice is typing…" for
// any user whose last_typed_at < 3s ago and isn't the current user.
subscribeWithCallbacks(
    await provider.get("typing").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            typingByKey.clear();
            for (const r of data.rows) {
                const t = readTypingRow(r);
                typingByKey.set(`${t.user_id}|${t.channel_id}`, t.last_typed_at);
            }
            scheduleRender();
        },
        onDelta(delta) {
            const positiveKeys = new Set(delta.positive.map((p) => {
                const t = readTypingRow(p);
                return `${t.user_id}|${t.channel_id}`;
            }));
            for (const neg of delta.negative) {
                const t = readTypingRow(neg);
                const key = `${t.user_id}|${t.channel_id}`;
                if (!positiveKeys.has(key)) typingByKey.delete(key);
            }
            for (const pos of delta.positive) {
                const t = readTypingRow(pos);
                typingByKey.set(`${t.user_id}|${t.channel_id}`, t.last_typed_at);
            }
            scheduleRender();
        },
    },
);

function addMembership(userId, channelId) {
    let user = membershipsByUser.get(userId);
    if (!user) {
        user = new Set();
        membershipsByUser.set(userId, user);
    }
    user.add(channelId);
    let chan = membershipsByChannel.get(channelId);
    if (!chan) {
        chan = new Set();
        membershipsByChannel.set(channelId, chan);
    }
    chan.add(userId);
}
function removeMembership(userId, channelId) {
    membershipsByUser.get(userId)?.delete(channelId);
    membershipsByChannel.get(channelId)?.delete(userId);
}

// ---------------------------------------------------------------------------
// Router — reflect URL into currentChannelId. Refresh preserves
// selection; navigation switches channel.
// ---------------------------------------------------------------------------
const routeHandle = router.currentRoute();
function applyRouteToState(match) {
    if (!match) return;
    if (match.pattern === "/channels/:channelId") {
        const next = match.params.channelId;
        if (typeof next === "string" && next !== currentChannelId) {
            currentChannelId = next;
            // Advance seen-cursor for the newly-viewed channel to
            // the newest message ts we know about. This is the
            // "unread clears when I look at the channel" behaviour.
            const newestTs = newestTsInChannel(next);
            if (newestTs > 0) lastSeenByChannel.set(next, newestTs);
            scheduleRender({ scrollToBottom: true });
        }
    }
}
applyRouteToState(routeHandle.get());
routeHandle.subscribe(() => applyRouteToState(routeHandle.get()));

function newestTsInChannel(channelId) {
    let newest = 0;
    for (const m of messagesById.values()) {
        if (m.channel_id === channelId && m.ts > newest) newest = m.ts;
    }
    return newest;
}

// ---------------------------------------------------------------------------
// Render — pure function over the mirrored state. Rebuilds each pane
// from scratch on every render (chat surface is small — three
// channels, ~20 messages — incremental DOM diffing isn't worth the
// machinery here).
// ---------------------------------------------------------------------------
// `var` on pendingScrollToBottom — load-bearing, same TDZ rationale
// as renderQueued above. The subscribe callbacks call scheduleRender
// during module init, before the file's textual bottom is reached.
var pendingScrollToBottom = false;
function scheduleRender({ scrollToBottom = false } = {}) {
    if (scrollToBottom) pendingScrollToBottom = true;
    if (renderQueued) return;
    renderQueued = true;
    queueMicrotask(() => {
        renderQueued = false;
        const scroll = pendingScrollToBottom;
        pendingScrollToBottom = false;
        render({ scrollToBottom: scroll });
    });
}

function render({ scrollToBottom }) {
    renderChannelList();
    renderStream({ scrollToBottom });
    renderPresence();
    renderTyping();
    updateComposeChrome();
}

function renderChannelList() {
    channelsEl.textContent = "";
    const principal = authRuntime.getPrincipal();
    const memberships = principal ? membershipsByUser.get(principal.id) ?? new Set() : new Set();
    const channels = Array.from(channelsById.values()).sort((a, b) => {
        // Stable order: admin_only channels sink to the bottom;
        // within a group, alphabetical.
        if (a.admin_only !== b.admin_only) return a.admin_only ? 1 : -1;
        return a.id.localeCompare(b.id);
    });
    for (const c of channels) {
        const row = document.createElement("div");
        row.className = "channel-row";
        row.dataset.testid = `channel-${c.id}`;
        row.dataset.channelId = c.id;
        if (c.id === currentChannelId) row.dataset.active = "true";
        const canSee = memberships.has(c.id) || !c.admin_only;
        if (!canSee) row.dataset.forbidden = "true";

        const name = document.createElement("span");
        name.className = "channel-name";
        name.textContent = c.title;
        row.appendChild(name);

        const badge = document.createElement("span");
        badge.className = "unread-badge";
        const unread = memberships.has(c.id) && c.id !== currentChannelId
            ? unreadCountFor(c.id)
            : 0;
        badge.dataset.count = String(unread);
        badge.dataset.testid = `unread-${c.id}`;
        badge.textContent = unread > 99 ? "99+" : String(unread);
        row.appendChild(badge);

        row.addEventListener("click", () => {
            void router.navigate(`/channels/${c.id}`);
        });

        channelsEl.appendChild(row);
    }
}

function unreadCountFor(channelId) {
    const cursor = lastSeenByChannel.get(channelId) ?? 0;
    let n = 0;
    for (const m of messagesById.values()) {
        if (m.channel_id === channelId && m.ts > cursor) n += 1;
    }
    return n;
}

function renderStream({ scrollToBottom }) {
    streamTitleEl.textContent = `#${currentChannelId}`;
    composeEl.placeholder = `Message #${currentChannelId}`;

    messagesEl.textContent = "";
    // Ordered ascending by ts — newest at the bottom (standard chat
    // read direction).
    const msgs = Array.from(messagesById.values())
        .filter((m) => m.channel_id === currentChannelId)
        .sort((a, b) => a.ts - b.ts);
    for (const m of msgs) {
        messagesEl.appendChild(renderMessage(m));
    }
    if (scrollToBottom) {
        // Defer to after layout so scrollHeight reflects the fresh
        // content.
        requestAnimationFrame(() => {
            messagesEl.scrollTop = messagesEl.scrollHeight;
        });
    }
}

function renderMessage(m) {
    const el = document.createElement("div");
    el.className = "message";
    el.dataset.testid = `message-${m.id}`;
    el.dataset.messageId = m.id;

    const meta = document.createElement("div");
    meta.className = "message-meta";
    const author = document.createElement("span");
    author.className = "message-author";
    const authorName = usersById.get(m.author_id)?.display_name ?? m.author_id;
    author.textContent = authorName;
    const when = document.createElement("span");
    when.textContent = formatTs(m.ts);
    meta.appendChild(author);
    meta.appendChild(when);
    el.appendChild(meta);

    const body = document.createElement("div");
    body.className = "message-body";
    body.textContent = m.body;
    el.appendChild(body);

    return el;
}

function formatTs(ms) {
    if (!Number.isFinite(ms)) return "";
    const d = new Date(ms);
    return `${d.getHours().toString().padStart(2, "0")}:${d.getMinutes().toString().padStart(2, "0")}`;
}

function renderPresence() {
    presenceEl.textContent = "";
    const now = Date.now();
    const users = Array.from(usersById.values()).sort((a, b) => a.id.localeCompare(b.id));
    for (const u of users) {
        const row = document.createElement("div");
        row.className = "presence-row";
        row.dataset.testid = `presence-${u.id}`;
        const online = (presenceByUser.get(u.id) ?? 0) > (now - 15_000);
        row.dataset.online = String(online);
        const dot = document.createElement("span");
        dot.className = "presence-dot";
        row.appendChild(dot);
        const name = document.createElement("span");
        name.textContent = u.display_name;
        row.appendChild(name);
        presenceEl.appendChild(row);
    }
}

function renderTyping() {
    typingEl.textContent = "";
    const principal = authRuntime.getPrincipal();
    const now = Date.now();
    const rowsToShow = [];
    for (const [key, at] of typingByKey.entries()) {
        if (at <= now - 3_000) continue;
        const [userId, channelId] = key.split("|");
        if (channelId !== currentChannelId) continue;
        if (principal && userId === principal.id) continue;
        const displayName = usersById.get(userId)?.display_name ?? userId;
        rowsToShow.push({ userId, displayName });
    }
    if (rowsToShow.length === 0) {
        const row = document.createElement("div");
        row.className = "typing-empty";
        row.textContent = ".";
        typingEl.appendChild(row);
        return;
    }
    for (const r of rowsToShow) {
        const row = document.createElement("div");
        row.className = "typing-row";
        row.dataset.testid = `typing-${r.userId}`;
        row.textContent = `${r.displayName} is typing…`;
        typingEl.appendChild(row);
    }
}

function updateComposeChrome() {
    const principal = authRuntime.getPrincipal();
    const memberships = principal
        ? membershipsByUser.get(principal.id) ?? new Set()
        : new Set();
    const canSend = principal && memberships.has(currentChannelId);
    composeEl.disabled = !canSend;
    sendBtn.disabled = !canSend;
    sendBtn.dataset.enabled = canSend ? "true" : "false";
}

// ---------------------------------------------------------------------------
// Send handler — the message-insert seam. Policy check first;
// denied → toast. Enter (without shift) submits.
// ---------------------------------------------------------------------------
async function handleSend() {
    const principal = authRuntime.getPrincipal();
    const body = composeEl.value.trim();
    if (!body) return;

    const decision = evaluateMessageSend({
        principal,
        targetChannelId: currentChannelId,
        membershipsByUser,
    });
    if (!decision.allowed) {
        showToast(decision.reason);
        return;
    }

    lastSentMessageIndex += 1;
    const id = `msg-${principal.id}-${Date.now()}-${lastSentMessageIndex}`;
    const spec = buildMessageInsertSpec({
        id,
        channelId: currentChannelId,
        authorId: principal.id,
        body,
        nowMs: Date.now(),
    });

    try {
        await provider.get("messages").apply(spec);
        composeEl.value = "";
        // Local seen-cursor advance so the send doesn't inflate our
        // own unread count if we quickly switch channels.
        const nowTs = Date.now();
        lastSeenByChannel.set(currentChannelId, nowTs);
        scheduleRender({ scrollToBottom: true });
    } catch (err) {
        console.error("[chat] message send failed", err);
        showToast(`Send failed: ${err?.message ?? String(err)}`);
    }
}
sendBtn.addEventListener("click", () => void handleSend());
composeEl.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter" && !ev.shiftKey) {
        ev.preventDefault();
        void handleSend();
    }
});

// ---------------------------------------------------------------------------
// Typing indicator — subscribe the compose textarea's `input` events
// through `eventCell` (delegated). Debounce the upsert so a burst of
// keystrokes coalesces into one dataset write per ~600ms.
// ---------------------------------------------------------------------------
const composeCell = eventCell("#compose", "input");
let typingUpsertTimer = null;
composeCell.subscribe(() => {
    const principal = authRuntime.getPrincipal();
    if (!principal) return;
    if (typingUpsertTimer) return; // debouncer already armed
    typingUpsertTimer = setTimeout(() => {
        typingUpsertTimer = null;
        const spec = buildTypingUpsertSpec({
            userId: principal.id,
            channelId: currentChannelId,
            nowMs: Date.now(),
        });
        // Fire-and-forget — the typing table is transient, a lost
        // write is harmless (the next keystroke re-arms the timer).
        void provider.get("typing").apply(spec).catch((err) => {
            console.warn("[chat] typing upsert failed", err);
        });
    }, 600);
});

// Also poke a render tick every second while the typing table has
// active entries — indicators need to age out even when no delta
// arrives.
setInterval(() => {
    if (typingByKey.size > 0) scheduleRender();
}, 1_000);

// ---------------------------------------------------------------------------
// Presence heartbeat — every 5s, upsert the current user's
// presence row. Presence sidebar's "online" check subscribes to
// the resulting deltas.
// ---------------------------------------------------------------------------
let presenceTimer = null;
function startPresence() {
    if (presenceTimer) return;
    const beat = () => {
        const principal = authRuntime.getPrincipal();
        if (!principal) return;
        const spec = buildPresenceUpsertSpec({
            userId: principal.id,
            nowMs: Date.now(),
        });
        void provider.get("presence").apply(spec).catch((err) => {
            console.warn("[chat] presence upsert failed", err);
        });
    };
    // Immediate first beat so the sidebar goes green on sign-in.
    beat();
    presenceTimer = setInterval(beat, 5_000);
}
function stopPresence() {
    if (presenceTimer) {
        clearInterval(presenceTimer);
        presenceTimer = null;
    }
}
authRuntime.subscribe(() => {
    if (authRuntime.getPrincipal()) startPresence();
    else stopPresence();
});

// Also poke a render tick every 3s so presence dots can age to grey
// without a delta.
setInterval(() => {
    if (presenceByUser.size > 0) scheduleRender();
}, 3_000);

// ---------------------------------------------------------------------------
// Auth buttons — flip the fake runtime. Every flip re-renders the
// UI because both role-gated visibility (which channels alice sees
// vs. carol sees) and the compose-enabled state depend on the
// principal.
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

// Default sign-in — the demo lands as alice (member).
authRuntime._setPrincipal(principalFor({ id: "alice", role: "member" }));

// ---------------------------------------------------------------------------
// Playwright hook — spec drives principal + inspects state without
// simulating DOM interactions where it doesn't need to.
// ---------------------------------------------------------------------------
window.__velaChat = {
    authRuntime,
    router,
    provider,
    principalFor,
    handleSend,
    evaluateMessageSend,
    setCurrentChannel(id) {
        void router.navigate(`/channels/${id}`);
    },
    setComposeValue(text) {
        composeEl.value = text;
    },
    async sendNow(body) {
        composeEl.value = body;
        await handleSend();
    },
    async fireTypingNow() {
        // Test hook: bypass the debounce so a spec can assert the
        // typing sidebar reflects a keystroke deterministically.
        const principal = authRuntime.getPrincipal();
        if (!principal) return;
        const spec = buildTypingUpsertSpec({
            userId: principal.id,
            channelId: currentChannelId,
            nowMs: Date.now(),
        });
        await provider.get("typing").apply(spec);
    },
    async firePresenceNow() {
        const principal = authRuntime.getPrincipal();
        if (!principal) return;
        const spec = buildPresenceUpsertSpec({
            userId: principal.id,
            nowMs: Date.now(),
        });
        await provider.get("presence").apply(spec);
    },
    getCurrentChannelId() {
        return currentChannelId;
    },
    getAllMessagesForChannel(id) {
        return Array.from(messagesById.values()).filter((m) => m.channel_id === id);
    },
    getPresence() {
        return Object.fromEntries(presenceByUser);
    },
    getTyping() {
        return Object.fromEntries(typingByKey);
    },
    getMemberships() {
        const out = {};
        for (const [uid, chans] of membershipsByUser) out[uid] = Array.from(chans);
        return out;
    },
    getUnreadCount(channelId) {
        return unreadCountFor(channelId);
    },
};

setStatus("ready");
document.documentElement.setAttribute("data-vela-chat-ready", "");
