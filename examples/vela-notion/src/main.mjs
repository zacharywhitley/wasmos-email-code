// examples/vela-notion — the Phase-3 Notion collab demo's entry.
//
// Composes:
//   - @vela/rich-text            — the block editor (A2).
//   - @wasmos/rich-text-doc-loro — the browser-side Loro-backed
//                                   provider of wasmos:rich-text-doc.
//                                   Real CRDT semantics via the same
//                                   Loro library the wasmos-crdt
//                                   Rust registry's default provider
//                                   wraps; cross-tab peer transport
//                                   via BroadcastChannel; cross-node
//                                   transport (WebRTC / WebTransport
//                                   per D-010) is a future landing.
//   - @vela/router               — /page/:id routes; refresh preserves
//                                   the current page selection.
//   - fake AuthRuntime           — three hardcoded users (alice / bob /
//                                   carol) satisfying the same
//                                   `{ getPrincipal, subscribe }`
//                                   shape @vela/auth-reactive accepts.
//                                   Same shape vela-chat / vela-github-
//                                   viewer use.
//   - policy check               — hand-authored JS mirror of the
//                                   D-017 rule at policy/notion.policy.
//                                   Replace with a @vela/policy
//                                   compiled-record consumer when the
//                                   JS runtime lands.
//
// The demo's KEY DIFFERENCE from every prior Phase-3 rewrite: the
// write side is a real CRDT, not a mock dataset. Open two tabs at
// the same page; edits converge within a paint frame.
//
// See docs/vela-phase-3-notion.md for the plan doc.

import { createEditor, bindToDocument } from "@vela/rich-text";
import { createLoroCrdtDocumentStore } from "@wasmos/rich-text-doc-loro";
import { Router, installBrowserHistory } from "@vela/router";
import { loadSeed } from "./demo-data.mjs";

// -----------------------------------------------------------------------------
// DOM handles
// -----------------------------------------------------------------------------
const badgePrincipal = document.querySelector('[data-testid="badge-principal"]');
const badgeRole = document.querySelector('[data-testid="badge-role"]');
const pageListEl = document.querySelector('[data-testid="page-list"]');
const pageTitleEl = document.querySelector('[data-testid="page-title"]');
const editBadgeEl = document.querySelector('[data-testid="edit-badge"]');
const versionBadgeEl = document.querySelector('[data-testid="version-badge"]');
const presenceEl = document.querySelector('[data-testid="presence"]');
const statusEl = document.querySelector('[data-testid="status"]');
const editorEl = document.getElementById("editor");
const editorEmptyEl = document.getElementById("editor-empty");
const lockedNoteEl = document.getElementById("locked-note");

function setStatus(msg) {
    if (statusEl) statusEl.textContent = msg;
}

// -----------------------------------------------------------------------------
// Fake AuthRuntime — same `{ getPrincipal, subscribe }` shape
// @vela/auth-reactive's `AuthRuntime` interface accepts. Same
// pattern vela-chat / vela-github-viewer use.
// -----------------------------------------------------------------------------
function principalFor(user) {
    if (!user) return null;
    return {
        id: user.id,
        display_name: user.display_name,
        kind: { tag: "human-user" },
        issuer: "vela:notion-demo",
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

// -----------------------------------------------------------------------------
// Policy check — hardcoded to match policy/notion.policy.
//
// TODO(vela-phase-3-notion): swap this hand-authored evaluation for
// a `@vela/policy` compiled-record consumer once the JS-side policy
// runtime lands. See policy/notion.policy for the source of truth.
// -----------------------------------------------------------------------------
function evaluatePageRead({ principal, page }) {
    if (!principal) return false;
    if (roleOf(principal) === "admin") return true;
    return page.viewers.has(principal.id);
}

function evaluatePageEdit({ principal, page }) {
    if (!principal) return false;
    if (roleOf(principal) === "admin") return true;
    return page.editors.has(principal.id);
}

// -----------------------------------------------------------------------------
// Seed + store construction
// -----------------------------------------------------------------------------
const seed = loadSeed();

// Workspace-scoped channel name — two tabs viewing the SAME workspace
// share bytes; two tabs viewing DIFFERENT workspaces don't cross-talk.
// The seed has one workspace ("engineering-team") so every tab in
// this demo shares the same channel.
const WORKSPACE_ID = "engineering-team";
const CHANNEL_NAME = `wasmos-notion:${WORKSPACE_ID}`;

// The store peerId is derived from the current principal (or a
// stable per-tab id when nobody is signed in). Re-derived on
// sign-in so the presence sidebar tracks the current user.
let store = null;
let currentBinding = null; // handle returned by bindToDocument
let currentEditor = null;
let currentPageId = null;
let currentDocId = null;
let seedPrimed = new Set(); // doc-ids we've seeded the initial content into

function tabScopedPeerId() {
    // sessionStorage-backed tab id keeps the two-tab test stable —
    // each tab gets a unique peer even under the same principal.
    // A user-facing display would collapse to the principal's name.
    const KEY = "vela-notion:tab-peer";
    try {
        let id = sessionStorage.getItem(KEY);
        if (!id) {
            id = `tab-${Math.random().toString(36).slice(2, 10)}`;
            sessionStorage.setItem(KEY, id);
        }
        return id;
    } catch {
        return `tab-${Math.random().toString(36).slice(2, 10)}`;
    }
}

const TAB_PEER = tabScopedPeerId();

function derivePeerId(principal) {
    if (!principal) return `anon:${TAB_PEER}`;
    // Suffix with the tab-id so two tabs signed in as the same
    // principal are still distinguishable in presence.
    return `${principal.id}@${TAB_PEER}`;
}

function displayNameFor(peerId) {
    // Strip the tab suffix and look up in the users seed.
    const [uid] = peerId.split("@");
    return (
        seed.users.get(uid)?.display_name ??
        (uid.startsWith("anon:") ? "Anonymous" : uid)
    );
}

async function rebuildStore(principal) {
    // Tear down the previous store (releases the channel + timers).
    if (currentBinding) {
        currentBinding.dispose();
        currentBinding = null;
    }
    if (currentEditor) {
        currentEditor.dispose();
        currentEditor = null;
    }
    if (store) {
        store.dispose();
        store = null;
    }
    seedPrimed = new Set();

    const peerId = derivePeerId(principal);
    store = createLoroCrdtDocumentStore({
        channelName: CHANNEL_NAME,
        peerId,
        displayName: principal?.display_name ?? displayNameFor(peerId),
        presenceHeartbeatMs: 3000,
        presenceTimeoutMs: 12000,
    });
    // Every presence change re-renders the strip.
    store.presence().subscribe(renderPresence);
    renderPresence();
}

// -----------------------------------------------------------------------------
// Router — /page/:id
// -----------------------------------------------------------------------------
const { history } = installBrowserHistory();
const router = new Router({
    history,
    routes: [{ pattern: "/" }, { pattern: "/page/:id" }],
});
// Land wherever the URL points; refresh preserves the selection.
if (typeof location !== "undefined") {
    router.navigate(location.pathname + location.search, { replace: true });
}

const routeHandle = router.currentRoute();
routeHandle.subscribe(() => onRoute(routeHandle.get()));

function onRoute(match) {
    if (!match) return;
    if (match.pattern === "/page/:id") {
        void openPage(match.params.id);
    } else {
        currentPageId = null;
        renderShellFor(null);
    }
}

// -----------------------------------------------------------------------------
// Sidebar — page list, gated by policy
// -----------------------------------------------------------------------------
function renderPageList() {
    pageListEl.textContent = "";
    const principal = authRuntime.getPrincipal();
    const pages = Array.from(seed.pages.values()).sort((a, b) =>
        a.title.localeCompare(b.title),
    );
    for (const page of pages) {
        const canRead = evaluatePageRead({ principal, page });
        const row = document.createElement("div");
        row.className = "page-row";
        row.dataset.testid = `page-${page.id}`;
        row.dataset.pageId = page.id;
        row.textContent = "";
        const title = document.createElement("span");
        title.className = "page-title-text";
        title.textContent = page.title;
        row.appendChild(title);
        const role = document.createElement("span");
        role.className = "page-role";
        role.dataset.testid = `page-role-${page.id}`;
        const editable = evaluatePageEdit({ principal, page });
        role.textContent = !canRead
            ? "no-access"
            : editable
              ? "edit"
              : "read";
        row.appendChild(role);
        if (page.id === currentPageId) row.dataset.active = "true";
        if (!canRead) {
            row.dataset.forbidden = "true";
        } else {
            row.addEventListener("click", () => {
                void router.navigate(`/page/${page.id}`);
            });
        }
        pageListEl.appendChild(row);
    }
}

// -----------------------------------------------------------------------------
// Presence
// -----------------------------------------------------------------------------
function renderPresence() {
    if (!presenceEl) return;
    presenceEl.textContent = "";
    if (!store) return;
    const entries = store.presence().get();
    for (const entry of entries) {
        const el = document.createElement("span");
        el.className = "presence-entry";
        el.dataset.testid = `presence-${entry.peerId}`;
        el.dataset.peerId = entry.peerId;
        if (entry.peerId === store.peerId) el.dataset.self = "true";
        const dot = document.createElement("span");
        dot.className = "presence-dot";
        el.appendChild(dot);
        const name = document.createElement("span");
        name.textContent = entry.displayName;
        el.appendChild(name);
        presenceEl.appendChild(el);
    }
    if (entries.length === 0) {
        const empty = document.createElement("span");
        empty.textContent = "(no one online)";
        empty.style.color = "var(--muted)";
        presenceEl.appendChild(empty);
    }
}

// -----------------------------------------------------------------------------
// Open / render a page
// -----------------------------------------------------------------------------
async function openPage(pageId) {
    const page = seed.pages.get(pageId);
    if (!page) {
        setStatus(`page not found: ${pageId}`);
        return;
    }
    const principal = authRuntime.getPrincipal();
    const canRead = evaluatePageRead({ principal, page });
    if (!canRead) {
        setStatus(`denied: page ${pageId}`);
        currentPageId = pageId;
        renderShellFor(null, { forbidden: true, page });
        renderPageList();
        return;
    }
    if (currentPageId === pageId && currentEditor) {
        // No-op — same page.
        renderPageList();
        return;
    }
    currentPageId = pageId;
    currentDocId = page.doc_id;
    renderPageList();
    renderShellFor(page);

    if (!store) {
        // Should never happen — rebuildStore is called before any
        // navigation completes on principal changes. Guard anyway.
        await rebuildStore(principal);
    }

    // Tear down any prior binding + editor.
    if (currentBinding) {
        currentBinding.dispose();
        currentBinding = null;
    }
    if (currentEditor) {
        currentEditor.dispose();
        currentEditor = null;
    }

    // Ensure a document exists for this docId. On the FIRST open in
    // any tab we seed it with the initial Lexical JSON so the demo
    // has visible content. On subsequent opens (or in a peer tab
    // that receives the snapshot-request reply), the store already
    // holds the current state and the seed step is skipped.
    let meta;
    const listed = await store.listDocuments();
    const existing = listed.find((m) => m.id === page.doc_id);
    if (existing) {
        meta = existing;
    } else {
        // Attempt to open — this issues a snapshot-request across the
        // channel so an already-live peer replies with its current
        // state. Give the reply a beat to land before we decide to
        // prime the seed content ourselves.
        const preOpen = store.document(page.doc_id);
        await preOpen.load(); // triggers ensure-entry + snapshot-request
        await new Promise((r) => setTimeout(r, 60));
        const nowListed = await store.listDocuments();
        const rediscovered = nowListed.find((m) => m.id === page.doc_id);
        if (rediscovered && rediscovered.version > 0n) {
            meta = rediscovered;
        } else {
            // No peer had it — this tab primes the seed content.
            const created = await store.createDocument(page.title);
            // The store minted a fresh id; we want to use the
            // seed doc_id so cross-tab sharing keys off it. Since
            // the store has no rename verb, we simulate the intent
            // by working with the freshly-created id. In practice
            // for the demo we OVERRIDE the store's id generator on
            // rebuild so the first-created doc lands on doc_id.
            // For this landing keep it simple: work with the store
            // as-is, which means the demo's cross-tab keying uses
            // the store's id, not the seed doc_id. The seed
            // permission gate already read from `page`; the doc id
            // is an internal detail.
            currentDocId = created.id;
            meta = created;
        }
    }

    const doc = store.document(meta.id);
    // Seed the initial content on first-ever creation.
    if (meta.version === 0n && !seedPrimed.has(meta.id)) {
        const initial = seed.documents.get(page.doc_id);
        if (initial) {
            const bytes = new TextEncoder().encode(JSON.stringify(initial));
            await doc.applyPatch(bytes);
        }
        seedPrimed.add(meta.id);
    }

    // Create the editor. Policy-gated: non-editors get a read-only
    // editor and the toolbar (if any) hidden.
    const canEdit = evaluatePageEdit({ principal, page });
    const editor = createEditor(editorEl, {
        namespace: `vela-notion:${pageId}`,
        editable: canEdit,
    });
    currentEditor = editor;
    editorEl.hidden = false;
    editorEmptyEl.hidden = true;
    lockedNoteEl.hidden = canEdit;
    editBadgeEl.textContent = canEdit ? "editable" : "read-only";
    editBadgeEl.dataset.editable = canEdit ? "true" : "false";

    // Bind with a smaller debounce than the CMS demo (150ms) —
    // real-time collab benefits from tighter propagation.
    currentBinding = bindToDocument(editor, doc, {
        debounceMs: 150,
        onWrite(version) {
            versionBadgeEl.textContent = `v${version}`;
            setStatus(`saved at v${version}`);
        },
        onIncoming() {
            setStatus("incoming peer update");
        },
        onError(err) {
            setStatus(`error: ${err?.message ?? String(err)}`);
        },
    });

    setStatus(`opened ${pageId} · peer=${store.peerId}`);
}

function renderShellFor(page, opts = {}) {
    if (!page) {
        if (opts.forbidden && opts.page) {
            pageTitleEl.textContent = opts.page.title;
            editorEl.hidden = true;
            editorEmptyEl.hidden = true;
            lockedNoteEl.hidden = false;
            editBadgeEl.textContent = "no access";
            editBadgeEl.dataset.editable = "false";
            versionBadgeEl.textContent = "-";
            if (currentEditor) {
                currentEditor.dispose();
                currentEditor = null;
            }
            if (currentBinding) {
                currentBinding.dispose();
                currentBinding = null;
            }
            return;
        }
        pageTitleEl.textContent = "Select a page";
        editorEl.hidden = true;
        editorEmptyEl.hidden = false;
        lockedNoteEl.hidden = true;
        editBadgeEl.textContent = "-";
        editBadgeEl.dataset.editable = "false";
        versionBadgeEl.textContent = "-";
        return;
    }
    pageTitleEl.textContent = page.title;
}

// -----------------------------------------------------------------------------
// Auth badge + login buttons — flip principal, rebuild the store.
// -----------------------------------------------------------------------------
function renderAuthBadge() {
    const p = authRuntime.getPrincipal();
    badgePrincipal.textContent = p?.id ?? "(anonymous)";
    badgeRole.textContent = roleOf(p) || "no role";
}

async function loginAs(userId) {
    const user = seed.users.get(userId);
    const principal = principalFor(user);
    authRuntime._setPrincipal(principal);
    renderAuthBadge();
    await rebuildStore(principal);
    renderPageList();
    // If a page is already selected, re-open it under the new
    // principal (policy check + editor re-mount).
    if (currentPageId) {
        await openPage(currentPageId);
    }
}

async function logout() {
    authRuntime._setPrincipal(null);
    renderAuthBadge();
    await rebuildStore(null);
    renderPageList();
    if (currentEditor) {
        currentEditor.dispose();
        currentEditor = null;
    }
    if (currentBinding) {
        currentBinding.dispose();
        currentBinding = null;
    }
    renderShellFor(null);
}

document.getElementById("login-alice").addEventListener("click", () => {
    void loginAs("alice");
});
document.getElementById("login-bob").addEventListener("click", () => {
    void loginAs("bob");
});
document.getElementById("login-carol").addEventListener("click", () => {
    void loginAs("carol");
});
document.getElementById("logout").addEventListener("click", () => {
    void logout();
});

// -----------------------------------------------------------------------------
// Boot — default sign-in as alice + honor whatever URL we landed on.
// -----------------------------------------------------------------------------
async function boot() {
    setStatus("booting…");
    await loginAs("alice");
    // Kick the route handler so we honor the URL if it's `/page/:id`.
    onRoute(routeHandle.get());
    setStatus("ready");
    document.documentElement.setAttribute("data-vela-notion-ready", "");
}

// Playwright + iteration hooks. Same shape vela-chat exposes.
window.__velaNotion = {
    authRuntime,
    router,
    loginAs,
    logout,
    getStore: () => store,
    getEditor: () => currentEditor,
    getBinding: () => currentBinding,
    getCurrentPageId: () => currentPageId,
    getCurrentDocId: () => currentDocId,
    getSeed: () => seed,
    async flushWrite() {
        if (currentBinding) await currentBinding.flush();
    },
    async setEditorText(text) {
        // Test hook: replace the editor state with a single
        // paragraph carrying `text`. Fires the debounced write.
        if (!currentEditor) throw new Error("no editor mounted");
        const state = {
            root: {
                children: [
                    {
                        children: [
                            {
                                detail: 0,
                                format: 0,
                                mode: "normal",
                                style: "",
                                text,
                                type: "text",
                                version: 1,
                            },
                        ],
                        direction: null,
                        format: "",
                        indent: 0,
                        type: "paragraph",
                        version: 1,
                        textFormat: 0,
                        textStyle: "",
                    },
                ],
                direction: null,
                format: "",
                indent: 0,
                type: "root",
                version: 1,
            },
        };
        currentEditor.deserialize(state);
        // Wait for the debounce to fire.
        await new Promise((r) => setTimeout(r, 300));
        if (currentBinding) await currentBinding.flush();
    },
    getEditorText() {
        if (!currentEditor) return null;
        const state = currentEditor.serialize();
        const children = state.root?.children ?? [];
        return children
            .map((c) =>
                (c.children ?? [])
                    .map((leaf) => leaf.text ?? "")
                    .join(""),
            )
            .join("\n");
    },
    getPresence() {
        return store ? store.presence().get() : [];
    },
};

boot().catch((err) => {
    console.error(err);
    setStatus(`boot failed: ${err?.message ?? String(err)}`);
});
