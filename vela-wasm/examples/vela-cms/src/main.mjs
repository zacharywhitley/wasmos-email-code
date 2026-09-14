// examples/vela-cms — the Phase-3 CMS demo's entry point.
//
// Composes:
//   - @vela/rich-text          — Lexical wrapper. `createEditor` +
//                                 `bindToDocument(editor, doc, {
//                                 debounceMs: 500 })` for the editor
//                                 view; `createEditor(..., { editable:
//                                 false })` + `editor.deserialize(state)`
//                                 for the read view.
//   - @wasmos/rich-text-doc    — `createInMemoryDocumentStore()` seeded
//                                 from seed/documents.json.
//   - @wasmos/blob-store       — `createInMemoryBlobStore()` seeded
//                                 from seed/blobs.json. Drag-drop
//                                 uploads add fresh entries at
//                                 runtime.
//   - @wasmos/dataset          — three mock tables (`users`,
//                                 `articles`, `categories`). `articles`
//                                 is the only mutated table; publish
//                                 fires a `dataset.apply` update.
//   - @vela/router             — four routes (`/`, `/articles/:slug`,
//                                 `/edit/:articleId`, `/new`).
//   - fake AuthRuntime         — three hardcoded users (alice/author,
//                                 bob/author, carol/reader) satisfying
//                                 the same `{ getPrincipal, subscribe }`
//                                 shape @vela/auth-reactive accepts.
//                                 A swap-in to @vela/identity-local +
//                                 @wasmos/auth is a caller-side change.
//   - policy check             — the four rules from policy/cms.policy.
//                                 Hard-coded in JS below with a TODO
//                                 pointing at the .policy file as
//                                 source of truth.
//
// See docs/vela-phase-3-cms.md for the plan doc.

import { subscribeWithCallbacks } from "@wasmos/dataset";
import { Router, installBrowserHistory } from "@vela/router";
import { createEditor, bindToDocument } from "@vela/rich-text";
import { $createImageNode } from "@vela/rich-text/nodes";
import { $getRoot, $getSelection, $isRangeSelection } from "lexical";
import { highlight } from "@vela/code-render";
import { createInMemoryNotifications } from "@wasmos/notifications";
import {
    notificationCell,
    resetUnreadCount,
    unreadCountCell,
} from "@wasmos/notifications/reactive-adapter";

import {
    createCmsProvider,
    createSeededBlobStore,
    createSeededDocumentStore,
    loadCmsSeed,
    readArticleRow,
    readCategoryRow,
    readUserRow,
    buildArticleInsertSpec,
    buildArticlePublishSpec,
    buildArticleTitleUpdateSpec,
    toSlug,
} from "./demo-data.mjs";

const statusEl = document.getElementById("status");
const mainEl = document.getElementById("main");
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
        issuer: "vela:cms-demo",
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
    // The composed views depend on the principal — article-list
    // visibility gates on author + role, so re-render on flip.
    scheduleRender();
    // Re-target the notifications badge at the new principal (or clear
    // it on sign-out). A directed post targeted at a different principal
    // is invisible to the current signed-in user, matching the store's
    // subscribe fan-out semantics.
    attachNotifCells(p?.id);
    closeNotifPanel();
}
authRuntime.subscribe(renderAuthBadge);

// ---------------------------------------------------------------------------
// Policy check — hardcoded to match policy/cms.policy. When a JS-side
// wasmos-policy runtime lands, replace these with compiled
// authorization-record consultations. Until then, this JS mirror IS
// the enforcement seam; the .policy file is the human-readable
// source of truth that a reviewer diffs against these functions.
//
// TODO(vela-phase-3-cms): swap this hand-authored evaluation for a
// `@vela/policy` compiled-record consumer once the JS-side policy
// runtime lands. See policy/cms.policy for the source of truth.
// ---------------------------------------------------------------------------
function evaluateArticleRead({ principal, article }) {
    if (!article) return { allowed: false };
    if (article.status === "published") return { allowed: true };
    if (!principal) return { allowed: false };
    if (article.author_id === principal.id) return { allowed: true };
    if (roleOf(principal) === "admin") return { allowed: true };
    return { allowed: false };
}
function evaluateArticleEdit({ principal, article }) {
    if (!article) return { allowed: false };
    if (!principal) return { allowed: false };
    if (article.author_id === principal.id) return { allowed: true };
    if (roleOf(principal) === "admin") return { allowed: true };
    return { allowed: false };
}
function evaluateArticleCreate({ principal }) {
    const r = roleOf(principal);
    return { allowed: r === "author" || r === "admin" };
}
function evaluateArticlePublish({ principal, article }) {
    if (!article) return { allowed: false };
    if (!principal) return { allowed: false };
    if (article.author_id === principal.id) return { allowed: true };
    if (roleOf(principal) === "admin") return { allowed: true };
    return { allowed: false };
}

// ---------------------------------------------------------------------------
// Toast — surface policy denials + write failures. Fades after 3s.
// ---------------------------------------------------------------------------
function showToast(msg) {
    const el = document.createElement("div");
    el.className = "toast";
    el.dataset.testid = "toast";
    el.textContent = msg;
    document.body.appendChild(el);
    setTimeout(() => el.remove(), 3000);
}

// ---------------------------------------------------------------------------
// Boot: router, providers, subscriptions.
// ---------------------------------------------------------------------------
const { history } = installBrowserHistory();
const router = new Router({
    history,
    routes: [
        { pattern: "/" },
        { pattern: "/articles/:slug" },
        { pattern: "/edit/:articleId" },
        { pattern: "/new" },
    ],
});

const seed = await loadCmsSeed();
const provider = createCmsProvider(seed);
const blobStore = await createSeededBlobStore(seed.blobs);
const docStore = await createSeededDocumentStore(seed.documents);

// ---------------------------------------------------------------------------
// Notifications — @wasmos/notifications wired for publish events. Publish
// fires a broadcast notification (targetPrincipal: undefined) so every
// signed-in reader sees the announcement. Cross-tab fan-out is enabled
// so a publish in tab A appears in tab B's bell without a page refresh.
// The reactive-adapter's unreadCountCell + notificationCell power the
// header badge + dropdown.
// ---------------------------------------------------------------------------
const notifications = createInMemoryNotifications({
    enableCrossTab: true,
    channelName: "wasmos-vela-cms-notifications",
});

// Per-principal cell handles; disposed + re-created on principal flip so
// the badge always reflects the signed-in user's directed + broadcast
// notifications (a broadcast is directed at everyone by design).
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
        empty.className = "empty";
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
        empty.className = "empty";
        empty.textContent = "No notifications yet.";
        notifListEl.appendChild(empty);
        return;
    }
    // Newest-first for the dropdown; store returns ascending.
    rows.reverse();
    for (const n of rows) {
        notifListEl.appendChild(renderNotifRow(n, principalId));
    }
}

function renderNotifRow(n, principalId) {
    const row = document.createElement("article");
    row.className = "notif-row" + (n.read ? "" : " unread");
    row.dataset.testid = `notif-${n.id}`;
    row.dataset.severity = n.severity;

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
        link.textContent = "Open";
        link.addEventListener("click", async (ev) => {
            ev.preventDefault();
            try { await notifications.markRead(n.id); } catch {}
            await resetUnreadCount(notifications, principalId);
            void router.navigate(n.actionUrl);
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
        // Mark-all-read on open — the badge should drop to zero once
        // the user has actually seen the list. resetUnreadCount refreshes
        // the reactive cell so subsequent posts still ping.
        await notifications.markAllRead(principalId);
        await resetUnreadCount(notifications, principalId);
    }
});
// Close on outside click so the dropdown doesn't stick.
document.addEventListener("click", (ev) => {
    if (notifPanelEl?.dataset.open !== "true") return;
    if (notifBellEl?.contains(ev.target)) return;
    if (notifPanelEl.contains(ev.target)) return;
    closeNotifPanel();
});

// Mirrors of the tables — updated by the subscribe callbacks. Render
// reads exclusively from these mirrors so there's no async work in
// the render path.
//
// `var` on renderQueued + friends — load-bearing, not stylistic (see
// the identical rationale in vela-github-viewer/src/main.mjs +
// vela-kanban/src/main.mjs — TDZ hoist matters here because subscribe
// callbacks fire during module init).
var renderQueued = false;
const usersById = new Map();
const articlesById = new Map();
const articlesBySlug = new Map();
const categoriesById = new Map();

// Users.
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
            scheduleRender();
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
            scheduleRender();
        },
    },
);

// Articles.
subscribeWithCallbacks(
    await provider.get("articles").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            articlesById.clear();
            articlesBySlug.clear();
            for (const r of data.rows) {
                const a = readArticleRow(r);
                articlesById.set(a.id, a);
                articlesBySlug.set(a.slug, a);
            }
            scheduleRender();
        },
        onDelta(delta) {
            // Same id in both halves is an update — drop from negative,
            // re-add from positive. Matches the kanban demo's shape.
            const posIds = new Set(delta.positive.map((p) => readArticleRow(p).id));
            for (const neg of delta.negative) {
                const a = readArticleRow(neg);
                if (!posIds.has(a.id)) {
                    articlesById.delete(a.id);
                    articlesBySlug.delete(a.slug);
                }
            }
            for (const pos of delta.positive) {
                const a = readArticleRow(pos);
                const prev = articlesById.get(a.id);
                if (prev && prev.slug !== a.slug) articlesBySlug.delete(prev.slug);
                articlesById.set(a.id, a);
                articlesBySlug.set(a.slug, a);
            }
            scheduleRender();
        },
    },
);

// Categories.
subscribeWithCallbacks(
    await provider.get("categories").subscribe({
        sql: "SELECT * FROM t",
        parameters: { tag: "positional", val: [] },
    }),
    {
        onInitial(data) {
            categoriesById.clear();
            for (const r of data.rows) {
                const c = readCategoryRow(r);
                categoriesById.set(c.id, c);
            }
            scheduleRender();
        },
        onDelta() {
            scheduleRender();
        },
    },
);

// ---------------------------------------------------------------------------
// Router. `var` on routeHandle — same TDZ-hoist rationale as
// vela-github-viewer.
// ---------------------------------------------------------------------------
var routeHandle = router.currentRoute();
routeHandle.subscribe(() => scheduleRender());

// ---------------------------------------------------------------------------
// Render. Small surface, so we rebuild main from scratch on every
// route change or state change. Editor views own their internal
// state (tearing down + re-mounting the editor on every keystroke
// would defeat the whole point) — we track the currently-mounted
// editor + tear it down when the route changes.
// ---------------------------------------------------------------------------
var mountedEditor = null;
var mountedBinding = null;
var mountedArticleId = null;
var lastRoutePattern = null;
var lastRouteParamsKey = null;

function scheduleRender() {
    if (renderQueued) return;
    renderQueued = true;
    queueMicrotask(() => {
        renderQueued = false;
        void render();
    });
}

async function render() {
    if (typeof routeHandle === "undefined" || routeHandle === null) return;
    const match = routeHandle.get();
    const pattern = match?.pattern ?? "/";
    const paramsKey = match ? JSON.stringify(match.params) : "";
    const routeChanged = pattern !== lastRoutePattern || paramsKey !== lastRouteParamsKey;

    // Tear down a mounted editor if the route no longer wants one, or
    // if the target article changed. Editor-in-place re-renders when
    // article metadata (title etc.) changes without a route change
    // should NOT re-mount — otherwise every autosave-driven metadata
    // subscribe tick would blow away the caret.
    if (routeChanged && mountedEditor) {
        try { mountedBinding?.dispose(); } catch {}
        try { mountedEditor.dispose(); } catch {}
        mountedEditor = null;
        mountedBinding = null;
        mountedArticleId = null;
    }
    lastRoutePattern = pattern;
    lastRouteParamsKey = paramsKey;

    try {
        if (!match || match.pattern === "/") {
            renderArticleList();
        } else if (match.pattern === "/articles/:slug") {
            await renderReadView(match.params);
        } else if (match.pattern === "/edit/:articleId") {
            await renderEditView(match.params);
        } else if (match.pattern === "/new") {
            await renderNewArticle();
        } else {
            renderNotFound("Unknown route.");
        }
    } catch (err) {
        console.error("[cms] render failed", err);
        mainEl.textContent = "";
        const p = document.createElement("p");
        p.className = "error";
        p.textContent = `Render error: ${err?.message ?? String(err)}`;
        mainEl.appendChild(p);
    }
}

// ---------------------------------------------------------------------------
// View: article list (route `/`).
//
// Two sections: Drafts (own + admin's-all), Published (everyone
// can see). The Drafts section is hidden entirely for readers.
// ---------------------------------------------------------------------------
function renderArticleList() {
    mainEl.textContent = "";

    const heading = document.createElement("h2");
    heading.className = "view-title";
    heading.textContent = "Articles";
    mainEl.appendChild(heading);

    const principal = authRuntime.getPrincipal();
    const canCreate = evaluateArticleCreate({ principal }).allowed;

    if (canCreate) {
        const newRow = document.createElement("div");
        newRow.className = "row";
        const newBtn = document.createElement("button");
        newBtn.className = "primary";
        newBtn.dataset.testid = "new-article";
        newBtn.textContent = "New article";
        newBtn.addEventListener("click", () => {
            void router.navigate("/new");
        });
        newRow.appendChild(newBtn);
        mainEl.appendChild(newRow);
    }

    const allArticles = Array.from(articlesById.values()).sort(
        (a, b) => b.created_at_ms - a.created_at_ms,
    );

    const visibleDrafts = allArticles.filter(
        (a) => a.status === "draft" &&
            evaluateArticleRead({ principal, article: a }).allowed,
    );
    const visiblePublished = allArticles.filter(
        (a) => a.status === "published" &&
            evaluateArticleRead({ principal, article: a }).allowed,
    );

    // Drafts section — hidden entirely if there are no visible drafts
    // (a reader with no admin role never sees this header).
    if (visibleDrafts.length > 0) {
        const draftsHeader = document.createElement("div");
        draftsHeader.className = "section-header";
        draftsHeader.dataset.testid = "section-drafts";
        draftsHeader.textContent = `Drafts (${visibleDrafts.length})`;
        mainEl.appendChild(draftsHeader);
        mainEl.appendChild(renderArticleCards(visibleDrafts, principal));
    }

    // Published section — always rendered (empty state if none).
    const pubHeader = document.createElement("div");
    pubHeader.className = "section-header";
    pubHeader.dataset.testid = "section-published";
    pubHeader.textContent = `Published (${visiblePublished.length})`;
    mainEl.appendChild(pubHeader);
    if (visiblePublished.length === 0) {
        const empty = document.createElement("p");
        empty.className = "empty";
        empty.dataset.testid = "empty-published";
        empty.textContent = "No published articles yet.";
        mainEl.appendChild(empty);
    } else {
        mainEl.appendChild(renderArticleCards(visiblePublished, principal));
    }
}

function renderArticleCards(articles, principal) {
    const list = document.createElement("div");
    list.className = "article-list";
    for (const a of articles) {
        const card = document.createElement("div");
        card.className = "article-card";
        card.dataset.testid = `article-card-${a.id}`;
        card.dataset.status = a.status;

        const left = document.createElement("div");
        const title = document.createElement("div");
        title.className = "article-title";
        title.textContent = a.title;
        left.appendChild(title);
        const meta = document.createElement("div");
        meta.className = "article-meta";
        const authorName = usersById.get(a.author_id)?.display_name ?? a.author_id;
        const catName = categoriesById.get(a.category_id)?.name ?? "";
        const catBit = catName ? ` · ${catName}` : "";
        meta.textContent = `${authorName}${catBit}`;
        left.appendChild(meta);

        const actions = document.createElement("div");
        actions.className = "article-actions";
        const badge = document.createElement("span");
        badge.className = "status-badge";
        badge.dataset.status = a.status;
        badge.textContent = a.status;
        actions.appendChild(badge);
        if (a.status === "published") {
            const viewLink = document.createElement("a");
            viewLink.href = `/articles/${a.slug}`;
            viewLink.dataset.testid = `view-${a.id}`;
            viewLink.textContent = "View";
            viewLink.addEventListener("click", (ev) => {
                ev.preventDefault();
                void router.navigate(`/articles/${a.slug}`);
            });
            actions.appendChild(viewLink);
        }
        if (evaluateArticleEdit({ principal, article: a }).allowed) {
            const editLink = document.createElement("a");
            editLink.href = `/edit/${a.id}`;
            editLink.dataset.testid = `edit-${a.id}`;
            editLink.textContent = "Edit";
            editLink.addEventListener("click", (ev) => {
                ev.preventDefault();
                void router.navigate(`/edit/${a.id}`);
            });
            actions.appendChild(editLink);
        }

        card.appendChild(left);
        card.appendChild(actions);
        list.appendChild(card);
    }
    return list;
}

// ---------------------------------------------------------------------------
// View: read (route `/articles/:slug`).
//
// Read-only editor mount: `editable: false` at construction, no
// bindToDocument, just load state via `doc.load()` + `deserialize`.
// ---------------------------------------------------------------------------
async function renderReadView({ slug }) {
    const article = articlesBySlug.get(slug);
    const principal = authRuntime.getPrincipal();
    if (!article || !evaluateArticleRead({ principal, article }).allowed) {
        renderNotFound();
        return;
    }

    mainEl.textContent = "";

    const header = document.createElement("header");
    const h = document.createElement("h2");
    h.textContent = article.title;
    h.dataset.testid = "read-title";
    header.appendChild(h);
    const meta = document.createElement("div");
    meta.className = "article-meta";
    meta.dataset.testid = "read-meta";
    const authorName = usersById.get(article.author_id)?.display_name ?? article.author_id;
    const catName = categoriesById.get(article.category_id)?.name ?? "";
    const catBit = catName ? ` · ${catName}` : "";
    const publishedBit = article.published_at_ms > 0
        ? ` · published ${new Date(article.published_at_ms).toISOString().slice(0, 10)}`
        : "";
    meta.textContent = `${authorName}${catBit}${publishedBit}`;
    header.appendChild(meta);
    mainEl.appendChild(header);

    const mount = document.createElement("article");
    mount.className = "editor-mount";
    mount.dataset.testid = "read-content";
    mainEl.appendChild(mount);

    const editor = createEditor(mount, {
        namespace: `vela-cms-read-${article.id}`,
        editable: false,
        codeBlockHighlighter: (code, lang) =>
            highlight(code, { language: lang ?? "text", theme: "github-dark" }),
        imageLoader: makeImageLoader(),
    });
    mountedEditor = editor;
    mountedArticleId = article.id;

    try {
        const doc = docStore.document(article.doc_id);
        const bytes = await doc.load();
        if (bytes.length > 0) {
            const state = JSON.parse(new TextDecoder().decode(bytes));
            editor.deserialize(state);
        }
    } catch (err) {
        const p = document.createElement("p");
        p.className = "error";
        p.textContent = `Failed to load article: ${err?.message ?? err}`;
        mainEl.appendChild(p);
    }
}

// ---------------------------------------------------------------------------
// View: edit (route `/edit/:articleId`). Author-only, policy-gated.
// ---------------------------------------------------------------------------
async function renderEditView({ articleId }) {
    const article = articlesById.get(articleId);
    const principal = authRuntime.getPrincipal();
    if (!article) {
        renderNotFound();
        return;
    }
    if (!evaluateArticleEdit({ principal, article }).allowed) {
        renderAccessDenied("edit this article");
        return;
    }

    mainEl.textContent = "";

    // Toolbar — title input + save/publish buttons + status line.
    const toolbar = document.createElement("div");
    toolbar.className = "toolbar";
    const titleInput = document.createElement("input");
    titleInput.type = "text";
    titleInput.className = "title-input";
    titleInput.dataset.testid = "title-input";
    titleInput.value = article.title;
    titleInput.setAttribute("aria-label", "Article title");
    let titleTimer = null;
    titleInput.addEventListener("input", () => {
        if (titleTimer) clearTimeout(titleTimer);
        titleTimer = setTimeout(async () => {
            const newTitle = titleInput.value;
            try {
                await provider.get("articles").apply(
                    buildArticleTitleUpdateSpec({ articleId, title: newTitle }),
                );
            } catch (err) {
                showToast(`Rename failed: ${err?.message ?? err}`);
            }
        }, 400);
    });
    toolbar.appendChild(titleInput);

    const grow = document.createElement("span");
    grow.className = "grow";
    toolbar.appendChild(grow);

    const statusPill = document.createElement("span");
    statusPill.className = "status-badge";
    statusPill.dataset.status = article.status;
    statusPill.dataset.testid = "edit-status-pill";
    statusPill.textContent = article.status;
    toolbar.appendChild(statusPill);

    const saveIndicator = document.createElement("span");
    saveIndicator.className = "status-line";
    saveIndicator.dataset.testid = "save-indicator";
    saveIndicator.textContent = "loading…";
    toolbar.appendChild(saveIndicator);

    const saveBtn = document.createElement("button");
    saveBtn.dataset.testid = "save-btn";
    saveBtn.textContent = "Save draft";
    toolbar.appendChild(saveBtn);

    const publishBtn = document.createElement("button");
    publishBtn.className = "primary";
    publishBtn.dataset.testid = "publish-btn";
    publishBtn.textContent = article.status === "published" ? "Republish" : "Publish";
    toolbar.appendChild(publishBtn);

    mainEl.appendChild(toolbar);

    // Editor mount.
    const mount = document.createElement("article");
    mount.className = "editor-mount";
    mount.contentEditable = "true";
    mount.dataset.testid = "editor-mount";
    mainEl.appendChild(mount);

    const editor = createEditor(mount, {
        namespace: `vela-cms-edit-${article.id}`,
        editable: true,
        codeBlockHighlighter: (code, lang) =>
            highlight(code, { language: lang ?? "text", theme: "github-dark" }),
        imageLoader: makeImageLoader(),
    });
    mountedEditor = editor;
    mountedArticleId = article.id;

    const doc = docStore.document(article.doc_id);

    // Wire drag-drop image handler BEFORE binding so a drop during
    // the initial load is captured. On drop → put bytes into the
    // blob-store, insert an ImageNode referencing the returned key.
    installImageDropHandler(mount, editor, article.id);

    const binding = bindToDocument(editor, doc, {
        debounceMs: 500,
        onWrite: (version) => {
            saveIndicator.textContent = `saved v${version}`;
        },
        onError: (err) => {
            saveIndicator.textContent = `error`;
            showToast(`Save failed: ${err?.message ?? err}`);
        },
    });
    mountedBinding = binding;
    saveIndicator.textContent = `saved v${binding.version() ?? 0}`;

    saveBtn.addEventListener("click", async () => {
        saveIndicator.textContent = "flushing…";
        try {
            await binding.flush();
            saveIndicator.textContent = `saved v${binding.version() ?? 0}`;
        } catch (err) {
            saveIndicator.textContent = `error`;
            showToast(`Save failed: ${err?.message ?? err}`);
        }
    });

    publishBtn.addEventListener("click", async () => {
        const cur = articlesById.get(articleId);
        const decision = evaluateArticlePublish({ principal, article: cur });
        if (!decision.allowed) {
            showToast(
                "You don't have permission to publish this article.",
            );
            return;
        }
        try {
            // Flush pending edits first so the published version
            // reflects the current buffer.
            await binding.flush();
            const nowMs = Date.now();
            const wasAlreadyPublished = cur.status === "published";
            await provider.get("articles").apply(
                buildArticlePublishSpec({ articleId, publishedAtMs: nowMs }),
            );
            // Navigate to the read view — the article now has
            // status='published' + a fresh published_at_ms.
            const updated = articlesById.get(articleId);
            if (updated) {
                // Post a notification for the draft → published transition
                // (a republish of an already-published article is not a
                // fresh event and shouldn't spam readers). Broadcast so
                // every signed-in reader across every open tab sees it.
                if (!wasAlreadyPublished) {
                    void postPublishNotification(updated).catch((err) => {
                        console.warn("[cms] publish notification failed", err);
                    });
                }
                void router.navigate(`/articles/${updated.slug}`);
            }
        } catch (err) {
            showToast(`Publish failed: ${err?.message ?? err}`);
        }
    });
}

// ---------------------------------------------------------------------------
// View: new-article (route `/new`). Author-only. Mints a fresh
// articles row + a fresh document, then redirects to the edit view.
// ---------------------------------------------------------------------------
async function renderNewArticle() {
    const principal = authRuntime.getPrincipal();
    if (!evaluateArticleCreate({ principal }).allowed) {
        renderAccessDenied("create a new article");
        return;
    }

    mainEl.textContent = "";
    setStatus("creating new article…");

    // Mint a fresh article + document.
    const nowMs = Date.now();
    const id = mintArticleId();
    const docMeta = await docStore.createDocument(`article ${id}`);
    const article = {
        id,
        slug: `${toSlug("untitled")}-${id.slice(-4)}`,
        title: "Untitled",
        doc_id: docMeta.id,
        author_id: principal.id,
        status: "draft",
        category_id: "general",
        created_at_ms: nowMs,
        published_at_ms: 0,
    };

    try {
        await provider.get("articles").apply(buildArticleInsertSpec(article));
    } catch (err) {
        showToast(`Create failed: ${err?.message ?? err}`);
        void router.navigate("/");
        return;
    }
    setStatus(`created ${id}; navigating to editor`);
    void router.navigate(`/edit/${id}`);
}

// Post a publish notification. Broadcast (`targetPrincipal: undefined`)
// so every signed-in reader — regardless of role — sees the new-article
// announcement in their header bell across every open tab.
async function postPublishNotification(article) {
    const author = usersById.get(article.author_id);
    const authorLabel = author?.display_name ?? article.author_id;
    return notifications.post({
        severity: "info",
        title: `New article: ${article.title}`,
        body: `${authorLabel} published "${article.title}".`,
        source: "cms",
        targetPrincipal: undefined, // broadcast
        actionUrl: `/articles/${article.slug}`,
    });
}

function mintArticleId() {
    const c = typeof globalThis === "object"
        ? globalThis.crypto
        : undefined;
    if (c && typeof c.randomUUID === "function") {
        return `art-${c.randomUUID().slice(0, 8)}`;
    }
    return `art-${Math.random().toString(36).slice(2, 10)}`;
}

// ---------------------------------------------------------------------------
// Image loader — wired to blobStore.get(). Every ImageNode instance
// hydrates through this. Returns a URL suitable for <img src>.
// ---------------------------------------------------------------------------
function makeImageLoader() {
    return async (key) => {
        const { bytes, metadata } = await blobStore.get(key);
        const blob = new Blob([bytes], { type: metadata.contentType });
        return URL.createObjectURL(blob);
    };
}

// ---------------------------------------------------------------------------
// Drag-drop image handler — on `drop`, read each image file's bytes,
// put them into the blob-store under a namespaced key, and insert an
// ImageNode into the editor referencing the returned key.
// ---------------------------------------------------------------------------
function installImageDropHandler(mount, editor, articleId) {
    mount.addEventListener("dragover", (ev) => {
        ev.preventDefault();
        mount.classList.add("dragover");
    });
    mount.addEventListener("dragleave", () => {
        mount.classList.remove("dragover");
    });
    mount.addEventListener("drop", async (ev) => {
        ev.preventDefault();
        mount.classList.remove("dragover");
        const files = Array.from(ev.dataTransfer?.files ?? []).filter(
            (f) => f.type.startsWith("image/"),
        );
        if (files.length === 0) return;
        for (const file of files) {
            try {
                const buf = new Uint8Array(await file.arrayBuffer());
                const ext = extForContentType(file.type);
                const uuid = mintImageId();
                const key = `articles/${articleId}/${uuid}.${ext}`;
                await blobStore.put({
                    key,
                    contentType: file.type,
                    bytes: buf,
                });
                editor.lexical.update(
                    () => {
                        const sel = $getSelection();
                        const node = $createImageNode({
                            blobKey: key,
                            alt: file.name,
                        });
                        if ($isRangeSelection(sel)) {
                            sel.insertNodes([node]);
                        } else {
                            $getRoot().append(node);
                        }
                    },
                    { discrete: true },
                );
            } catch (err) {
                showToast(`Image upload failed: ${err?.message ?? err}`);
            }
        }
    });
}

function extForContentType(type) {
    switch (type) {
        case "image/png": return "png";
        case "image/jpeg": return "jpg";
        case "image/webp": return "webp";
        case "image/gif": return "gif";
        case "image/svg+xml": return "svg";
        default: return "bin";
    }
}

function mintImageId() {
    const c = typeof globalThis === "object" ? globalThis.crypto : undefined;
    if (c && typeof c.randomUUID === "function") {
        return c.randomUUID().slice(0, 8);
    }
    return Math.random().toString(36).slice(2, 10);
}

// ---------------------------------------------------------------------------
// Shared: not-found + access-denied empty states.
// ---------------------------------------------------------------------------
function renderNotFound() {
    mainEl.textContent = "";
    const wrap = document.createElement("div");
    wrap.className = "not-found";
    wrap.dataset.testid = "not-found";
    const title = document.createElement("h2");
    title.textContent = "Article not found";
    const body = document.createElement("p");
    body.textContent =
        "The article you're looking for doesn't exist, or you don't have access.";
    const back = document.createElement("a");
    back.href = "/";
    back.textContent = "Back to articles";
    back.addEventListener("click", (ev) => {
        ev.preventDefault();
        void router.navigate("/");
    });
    wrap.appendChild(title);
    wrap.appendChild(body);
    wrap.appendChild(back);
    mainEl.appendChild(wrap);
}

function renderAccessDenied(what) {
    mainEl.textContent = "";
    const wrap = document.createElement("div");
    wrap.className = "not-found";
    wrap.dataset.testid = "access-denied";
    const title = document.createElement("h2");
    title.textContent = "Access denied";
    const body = document.createElement("p");
    body.textContent = `You don't have permission to ${what}.`;
    const back = document.createElement("a");
    back.href = "/";
    back.textContent = "Back to articles";
    back.addEventListener("click", (ev) => {
        ev.preventDefault();
        void router.navigate("/");
    });
    wrap.appendChild(title);
    wrap.appendChild(body);
    wrap.appendChild(back);
    mainEl.appendChild(wrap);
}

// ---------------------------------------------------------------------------
// Auth buttons — flip the fake runtime. Every flip re-renders the UI
// because the article-list visibility gate + read/edit gates all
// consult the principal.
// ---------------------------------------------------------------------------
function usersFromSeed() {
    return {
        alice: { id: "alice", role: usersById.get("alice")?.role ?? "author" },
        bob: { id: "bob", role: usersById.get("bob")?.role ?? "author" },
        carol: { id: "carol", role: usersById.get("carol")?.role ?? "reader" },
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

// Default sign-in — the demo lands as alice (author) so the Drafts
// section is immediately populated.
authRuntime._setPrincipal(principalFor({ id: "alice", role: "author" }));

// ---------------------------------------------------------------------------
// Playwright hook — spec drives principal + inspects state without
// simulating DOM interactions where it doesn't need to.
// ---------------------------------------------------------------------------
window.__velaCms = {
    authRuntime,
    router,
    provider,
    blobStore,
    docStore,
    notifications,
    principalFor,
    evaluateArticleRead,
    evaluateArticleEdit,
    evaluateArticleCreate,
    evaluateArticlePublish,
    getArticleIds() {
        return Array.from(articlesById.keys());
    },
    getArticles() {
        return Array.from(articlesById.values());
    },
    getVisibleArticleIds() {
        const principal = authRuntime.getPrincipal();
        return Array.from(articlesById.values())
            .filter((a) => evaluateArticleRead({ principal, article: a }).allowed)
            .map((a) => a.id);
    },
    getVisibleDraftIds() {
        const principal = authRuntime.getPrincipal();
        return Array.from(articlesById.values())
            .filter((a) => a.status === "draft" &&
                evaluateArticleRead({ principal, article: a }).allowed)
            .map((a) => a.id);
    },
    getVisiblePublishedIds() {
        const principal = authRuntime.getPrincipal();
        return Array.from(articlesById.values())
            .filter((a) => a.status === "published" &&
                evaluateArticleRead({ principal, article: a }).allowed)
            .map((a) => a.id);
    },
    navigate(path) {
        return router.navigate(path);
    },
    getCurrentPattern() {
        return routeHandle.get()?.pattern ?? "/";
    },
    getCurrentEditor() {
        return mountedEditor;
    },
    getCurrentBinding() {
        return mountedBinding;
    },
    getMountedArticleId() {
        return mountedArticleId;
    },
    // Test hook to simulate a drag-drop upload without a synthetic
    // DataTransfer event (which is hard to stage cross-engine).
    async putSeedImage(articleId, name, bytes, contentType = "image/png") {
        const key = `articles/${articleId}/${name}`;
        await blobStore.put({ key, contentType, bytes });
        if (mountedEditor && mountedArticleId === articleId) {
            mountedEditor.lexical.update(
                () => {
                    $getRoot().append(
                        $createImageNode({ blobKey: key, alt: name }),
                    );
                },
                { discrete: true },
            );
        }
        return key;
    },
};

setStatus("ready");
document.documentElement.setAttribute("data-vela-cms-ready", "");

// Kick off initial render (in case the subscribe callbacks all fired
// synchronously before the microtask scheduler picked them up).
scheduleRender();
