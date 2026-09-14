// Worked example — @wasmos/notifications end-to-end.
//
// Wires an in-memory `createInMemoryNotifications` store into two
// panels:
//
//   - Left panel: a form that composes a `PostRequest` and calls
//     `store.post(request)`. Empty target field = broadcast.
//   - Right panel: a live inbox subscribed to a chosen principal.
//     Toggling the picker closes the current subscription + opens
//     a new one for the picked principal. The unread badge counts
//     unread rows returned by `store.listNotifications(principal,
//     { onlyUnread: true })` — re-listed on every touch that
//     changes read-state.
//
// No `@vela/reactive` here — the reactive-adapter subpath is a
// separate demo shape. Consumer of `@wasmos/notifications`'s
// low-level API only.

import { createInMemoryNotifications } from "@wasmos/notifications";

const store = createInMemoryNotifications();

const inboxEl = document.getElementById("inbox");
const logEl = document.getElementById("log");
const currentPrincipalEl = document.getElementById("current-principal");
const principalPickerEl = document.getElementById("principal-picker");
const unreadBadgeEl = document.getElementById("unread-badge");
const markAllReadBtn = document.getElementById("mark-all-read");
const postForm = document.getElementById("post-form");

let currentPrincipal = principalPickerEl.value;
let currentSubscription = null;

// ---------------------------------------------------------------------------
// Log helper
// ---------------------------------------------------------------------------

function log(...args) {
    const line = args
        .map((a) => (typeof a === "string" ? a : JSON.stringify(a, jsonReplacer)))
        .join(" ");
    logEl.textContent += `${new Date().toISOString().slice(11, 19)} ${line}\n`;
    logEl.scrollTop = logEl.scrollHeight;
}

// BigInt-safe JSON stringify — the WIT-derived types use bigint for
// createdAtMs; the log renderer treats them as their string form so
// the log stays readable.
function jsonReplacer(_k, v) {
    return typeof v === "bigint" ? v.toString() : v;
}

// ---------------------------------------------------------------------------
// Post form — reads the fields, dispatches a `store.post` call.
// ---------------------------------------------------------------------------

postForm.addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const form = new FormData(postForm);
    const target = (form.get("target") ?? "").trim();
    const body = (form.get("body") ?? "").trim();
    const actionUrl = (form.get("actionUrl") ?? "").trim();
    const request = {
        severity: form.get("severity") ?? "info",
        title: (form.get("title") ?? "").trim(),
        body: body.length > 0 ? body : undefined,
        source: (form.get("source") ?? "demo").trim() || "demo",
        targetPrincipal: target.length > 0 ? target : undefined,
        actionUrl: actionUrl.length > 0 ? actionUrl : undefined,
    };
    try {
        const posted = await store.post(request);
        log("posted", { id: posted.id, target: posted.targetPrincipal ?? "(broadcast)" });
        // Clear only title/body so the caller can spam variants.
        postForm.elements.title.value = "";
        postForm.elements.body.value = "";
        postForm.elements.actionUrl.value = "";
    } catch (err) {
        log("post failed:", String(err));
    }
});

// ---------------------------------------------------------------------------
// Inbox — re-lists on every touch to keep the panel authoritative.
// ---------------------------------------------------------------------------

async function refreshInbox() {
    const listed = await store.listNotifications(currentPrincipal, {
        onlyUnread: false,
        limit: undefined,
        sinceMs: undefined,
    });
    // Reverse for newest-first display; the store's list is ascending.
    listed.reverse();
    inboxEl.replaceChildren(...listed.map(renderNotification));
    await refreshUnreadBadge();
}

async function refreshUnreadBadge() {
    const unread = await store.listNotifications(currentPrincipal, {
        onlyUnread: true,
        limit: undefined,
        sinceMs: undefined,
    });
    unreadBadgeEl.textContent = String(unread.length);
    unreadBadgeEl.dataset.count = String(unread.length);
}

function renderNotification(n) {
    const article = document.createElement("article");
    article.className = "notification" + (n.read ? "" : " unread");
    article.dataset.severity = n.severity;
    article.dataset.id = n.id;

    const header = document.createElement("div");
    header.className = "notification-header";
    const title = document.createElement("span");
    title.className = "notification-title";
    title.textContent = n.title;
    const meta = document.createElement("span");
    meta.className = "notification-meta";
    meta.textContent = renderMeta(n);
    header.append(title, meta);
    article.append(header);

    if (n.body) {
        const body = document.createElement("div");
        body.className = "notification-body";
        body.textContent = n.body;
        article.append(body);
    }

    const actions = document.createElement("div");
    actions.className = "notification-actions";
    if (n.actionUrl) {
        const link = document.createElement("a");
        link.href = n.actionUrl;
        link.textContent = "Open";
        link.target = "_blank";
        link.rel = "noopener";
        actions.append(link);
    }
    if (!n.read) {
        const markReadBtn = document.createElement("button");
        markReadBtn.type = "button";
        markReadBtn.textContent = "Mark read";
        markReadBtn.addEventListener("click", async () => {
            await store.markRead(n.id);
            log("mark-read", { id: n.id });
            await refreshInbox();
        });
        actions.append(markReadBtn);
    }
    const deleteBtn = document.createElement("button");
    deleteBtn.type = "button";
    deleteBtn.textContent = "Delete";
    deleteBtn.addEventListener("click", async () => {
        await store.deleteNotification(n.id);
        log("delete", { id: n.id });
        await refreshInbox();
    });
    actions.append(deleteBtn);
    article.append(actions);

    return article;
}

function renderMeta(n) {
    const parts = [];
    parts.push(n.source);
    if (n.targetPrincipal) {
        parts.push(`→ ${n.targetPrincipal}`);
    } else {
        parts.push("→ (broadcast)");
    }
    const ts = new Date(Number(n.createdAtMs));
    parts.push(ts.toISOString().slice(11, 19));
    return parts.join(" · ");
}

// ---------------------------------------------------------------------------
// Subscription pull loop — one live subscription per current principal.
// ---------------------------------------------------------------------------

async function startSubscription(principal) {
    if (currentSubscription) {
        currentSubscription.close();
        currentSubscription = null;
    }
    const sub = store.subscribe(principal);
    currentSubscription = sub;
    log("subscribe", { principal });
    // Fire-and-forget pull loop; captures `sub` so a subsequent
    // `sub.close()` from the picker teardown cleanly interrupts.
    (async () => {
        try {
            while (true) {
                const n = await sub.next();
                log("delivered", {
                    id: n.id,
                    target: n.targetPrincipal ?? "(broadcast)",
                });
                await refreshInbox();
            }
        } catch (err) {
            // Terminal — subscription closed. Silent teardown.
            if (currentSubscription === sub) {
                currentSubscription = null;
            }
            log("subscription closed:", String(err));
        }
    })();
}

// ---------------------------------------------------------------------------
// Principal picker — swap subscription target.
// ---------------------------------------------------------------------------

principalPickerEl.addEventListener("change", async () => {
    currentPrincipal = principalPickerEl.value;
    currentPrincipalEl.textContent = currentPrincipal;
    await refreshInbox();
    await startSubscription(currentPrincipal);
});

// ---------------------------------------------------------------------------
// Mark-all-read control.
// ---------------------------------------------------------------------------

markAllReadBtn.addEventListener("click", async () => {
    const n = await store.markAllRead(currentPrincipal);
    log("mark-all-read", { principal: currentPrincipal, marked: n });
    await refreshInbox();
});

// ---------------------------------------------------------------------------
// Seed a couple of notifications so a fresh visitor sees something.
// ---------------------------------------------------------------------------

async function seed() {
    await store.post({
        severity: "success",
        title: "Welcome to the notifications demo",
        body: "This is a directed post — every principal picker except alice will see zero rows until you compose something targeting them (or leave the target blank for a broadcast).",
        source: "demo",
        targetPrincipal: "alice",
        actionUrl: undefined,
    });
    await store.post({
        severity: "info",
        title: "Try posting a broadcast",
        body: "Leave the 'target principal' field blank and every principal on the picker will see the same row.",
        source: "demo",
        targetPrincipal: undefined,
        actionUrl: undefined,
    });
}

// ---------------------------------------------------------------------------
// Boot
// ---------------------------------------------------------------------------

(async () => {
    await seed();
    currentPrincipalEl.textContent = currentPrincipal;
    await refreshInbox();
    await startSubscription(currentPrincipal);
})();
