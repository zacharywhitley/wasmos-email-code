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
import {
    createLoroCrdtDocumentStore,
    peerColor,
} from "@wasmos/rich-text-doc-loro";
import { Router, installBrowserHistory } from "@vela/router";
import {
    $getSelection,
    $isRangeSelection,
    COMMAND_PRIORITY_LOW,
    SELECTION_CHANGE_COMMAND,
} from "lexical";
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
const peerCursorOverlayEl = document.getElementById("peer-cursor-overlay");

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
// Cursor + selection presence — teardown hooks for the current page.
let currentSelectionCleanup = null; // unregister the Lexical command listener
let currentEphemeralUnsub = null; // unsubscribe the peers-changed listener
let currentPeerCursors = []; // last snapshot rendered — used for redraw on resize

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
        // Real-time cursor + selection overlays via
        // Loro's EphemeralStore. Debounced at 100ms so per-keystroke
        // selection-change events don't flood the channel; TTL 15s
        // so a peer that closed its tab drops off remote overlays
        // within one presence-timeout window.
        enableEphemeral: true,
        ephemeralTtlMs: 15000,
        ephemeralDebounceMs: 100,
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

    // Tear down any prior binding + editor + cursor listeners.
    teardownPeerCursorTracking();
    if (currentBinding) {
        currentBinding.dispose();
        currentBinding = null;
    }
    if (currentEditor) {
        currentEditor.dispose();
        currentEditor = null;
    }

    // Ensure a document exists for `page.doc_id`. `store.document(id)`
    // lazily opens the entry (via the ensureEntry snapshot-request
    // path in the Loro store) and returns a handle keyed on the seed
    // doc_id so cross-tab peers converge on the same key.
    //
    // Opening triggers a snapshot-request on the BroadcastChannel;
    // give any live peer a beat to reply before deciding whether
    // this tab primes the seed content. If a peer had the doc, its
    // snapshot-reply landed in the ~100ms wait; otherwise we seed
    // the initial content ourselves.
    const doc = store.document(page.doc_id);
    await doc.load(); // touch to trigger ensureEntry
    await new Promise((r) => setTimeout(r, 120));
    const meta = await doc.getMetadata();
    if (meta.version === 0n && !seedPrimed.has(page.doc_id)) {
        const initial = seed.documents.get(page.doc_id);
        if (initial) {
            const bytes = new TextEncoder().encode(JSON.stringify(initial));
            await doc.applyPatch(bytes);
        }
        seedPrimed.add(page.doc_id);
    }
    currentDocId = page.doc_id;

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

    // Wire cursor + selection presence for this document. Local
    // selection changes push into `doc.updateEphemeral`; remote peer
    // updates trigger a re-render of the overlay layer.
    setupPeerCursorTracking(editor, doc);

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
            teardownPeerCursorTracking();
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
    teardownPeerCursorTracking();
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
// Cursor + selection presence — Lexical selection tracking + DOM
// overlay rendering.
//
// The wire shape is `{ blockIndex, offset }` positions where
// `blockIndex` is the 0-based index into the editor's root
// `.children` (which both peers' CRDT-converged docs share) and
// `offset` is a character count into that block's concatenated
// text. See EphemeralPosition in @wasmos/rich-text-doc-loro for
// the rationale (Lexical NodeKey is per-session, blockIndex is
// CRDT-stable).
// -----------------------------------------------------------------------------

function setupPeerCursorTracking(editor, doc) {
    teardownPeerCursorTracking();
    // Register a Lexical SELECTION_CHANGE_COMMAND listener via the
    // .lexical escape hatch. We read the current selection on every
    // fire and push into ephemeral state; @wasmos/rich-text-doc-loro
    // debounces at 100ms so per-keystroke fires don't flood.
    const lex = editor.lexical;
    const unregisterCmd = lex.registerCommand(
        SELECTION_CHANGE_COMMAND,
        () => {
            pushLocalSelection(doc);
            return false; // don't consume — let other listeners run
        },
        COMMAND_PRIORITY_LOW,
    );
    currentSelectionCleanup = () => {
        try {
            unregisterCmd();
        } catch {
            /* ignore */
        }
    };

    // Push an initial state so the peer overlay is populated
    // before the user takes the first action.
    pushLocalSelection(doc);

    // Subscribe to remote peer updates. Filter self out of the
    // rendered set — a user doesn't need to see their own cursor
    // as an overlay (the native browser caret already renders it).
    const ownPeerId = store?.peerId;
    currentEphemeralUnsub = doc.subscribeEphemeral((peers) => {
        currentPeerCursors = peers.filter(
            (p) => p.peerId !== ownPeerId && (p.cursor || p.selection),
        );
        renderPeerCursors();
    });

    // Redraw on resize + editor scroll — DOMRects change with
    // viewport width and scrolling. `resize` covers the coarse case;
    // an editor-scoped `scroll` on the .editor-shell covers the fine.
    const onResize = () => renderPeerCursors();
    window.addEventListener("resize", onResize);
    const shell = document.querySelector(".editor-shell");
    if (shell) shell.addEventListener("scroll", onResize, { passive: true });
    const priorCleanup = currentSelectionCleanup;
    currentSelectionCleanup = () => {
        try {
            priorCleanup?.();
        } finally {
            window.removeEventListener("resize", onResize);
            if (shell) shell.removeEventListener("scroll", onResize);
        }
    };
}

function teardownPeerCursorTracking() {
    if (currentSelectionCleanup) {
        try {
            currentSelectionCleanup();
        } catch {
            /* ignore */
        }
        currentSelectionCleanup = null;
    }
    if (currentEphemeralUnsub) {
        try {
            currentEphemeralUnsub();
        } catch {
            /* ignore */
        }
        currentEphemeralUnsub = null;
    }
    currentPeerCursors = [];
    clearOverlay();
}

function pushLocalSelection(doc) {
    if (!currentEditor) return;
    let cursor = null;
    let selection = null;
    // Lexical's `read()` sets up a valid EditorState context so
    // `$getSelection()` and node-tree navigation are safe.
    currentEditor.lexical.getEditorState().read(() => {
        const sel = $getSelection();
        if (!$isRangeSelection(sel)) return;
        cursor = pointToPosition(sel.focus);
        if (!sel.isCollapsed()) {
            const anchor = pointToPosition(sel.anchor);
            const focus = pointToPosition(sel.focus);
            if (anchor && focus) selection = { anchor, focus };
        }
    });
    doc.updateEphemeral({ cursor, selection });
}

function pointToPosition(point) {
    // Walk up from the selection's point node to its top-level
    // block, count that block's index within root.children, and
    // sum the text offsets of preceding leaves within the block
    // plus the point.offset.
    if (!point) return null;
    try {
        const node = point.getNode();
        if (!node) return null;
        const top = node.getTopLevelElement?.() ?? node.getTopLevelElementOrThrow?.();
        if (!top) return null;
        const root = top.getParent?.();
        if (!root) return null;
        const children = root.getChildren?.() ?? [];
        const blockIndex = children.findIndex((c) => c.is(top));
        if (blockIndex < 0) return null;

        // Sum text offset within the block up to (but not including)
        // the point node, then add the point.offset. For text points
        // that's a straightforward character walk; for element points,
        // we sum every descendant's text length up to point.offset
        // children.
        let offset = 0;
        const isTextPoint = point.type === "text";
        const walk = (n) => {
            // Stop if we've reached the target node.
            if (n.is(node)) {
                if (isTextPoint) offset += point.offset;
                return true; // done
            }
            const kids = n.getChildren?.();
            if (kids && kids.length > 0) {
                for (const k of kids) {
                    if (walk(k)) return true;
                }
                return false;
            }
            // Leaf: accumulate its text length.
            const text = n.getTextContent?.() ?? "";
            offset += text.length;
            return false;
        };
        // If the point is an element point, sum children up to
        // `point.offset` then stop.
        if (!isTextPoint) {
            const kids = top.getChildren?.() ?? [];
            const upTo = Math.min(point.offset, kids.length);
            for (let i = 0; i < upTo; i++) {
                offset += kids[i]?.getTextContent?.().length ?? 0;
            }
        } else {
            walk(top);
        }
        return { blockIndex, offset };
    } catch {
        return null;
    }
}

function clearOverlay() {
    if (peerCursorOverlayEl) peerCursorOverlayEl.textContent = "";
}

function renderPeerCursors() {
    if (!peerCursorOverlayEl) return;
    peerCursorOverlayEl.textContent = "";
    if (currentPeerCursors.length === 0) return;
    if (!editorEl || editorEl.hidden) return;
    const overlayRect = peerCursorOverlayEl.getBoundingClientRect();
    for (const peer of currentPeerCursors) {
        // Draw selection first (behind cursor).
        if (peer.selection) {
            const rects = rectsForRange(peer.selection.anchor, peer.selection.focus);
            for (const r of rects) {
                const el = document.createElement("div");
                el.className = "peer-selection-rect";
                el.dataset.testid = `peer-selection-${peer.peerId}`;
                el.style.left = `${r.left - overlayRect.left}px`;
                el.style.top = `${r.top - overlayRect.top}px`;
                el.style.width = `${r.width}px`;
                el.style.height = `${r.height}px`;
                el.style.background = peer.color;
                peerCursorOverlayEl.appendChild(el);
            }
        }
        if (peer.cursor) {
            const r = rectForPoint(peer.cursor);
            if (r) {
                const bar = document.createElement("div");
                bar.className = "peer-cursor";
                bar.dataset.testid = `peer-cursor-${peer.peerId}`;
                bar.dataset.peerId = peer.peerId;
                bar.style.left = `${r.left - overlayRect.left}px`;
                bar.style.top = `${r.top - overlayRect.top}px`;
                bar.style.height = `${r.height}px`;
                bar.style.background = peer.color;
                const badge = document.createElement("div");
                badge.className = "peer-cursor-badge";
                badge.style.background = peer.color;
                badge.textContent = peer.displayName ?? peer.peerId;
                bar.appendChild(badge);
                peerCursorOverlayEl.appendChild(bar);
            }
        }
    }
}

function blockElementAt(blockIndex) {
    // The editor root's DOM children map 1:1 to the Lexical
    // root.children after Lexical's reconciler has flushed. This
    // is safe because we only render on subscribeEphemeral fires,
    // which run in a microtask AFTER Lexical's own update batch.
    const kids = editorEl?.children;
    if (!kids || blockIndex < 0 || blockIndex >= kids.length) return null;
    return kids[blockIndex];
}

function walkTextNodes(root, cb) {
    // Depth-first walk of text nodes under `root`, invoking
    // `cb(node, priorLength)` where `priorLength` is the number
    // of text characters BEFORE this node within the block. The
    // walk stops when `cb` returns a truthy value.
    let priorLen = 0;
    const stack = [root];
    while (stack.length > 0) {
        const n = stack.pop();
        if (!n) continue;
        if (n.nodeType === 3) {
            // Text node.
            const stopped = cb(n, priorLen);
            if (stopped) return true;
            priorLen += n.data.length;
        } else if (n.nodeType === 1) {
            // Push children in reverse so pop order matches source
            // order (this DFS is text-content ordering — matches
            // Lexical's textContent).
            const list = n.childNodes;
            for (let i = list.length - 1; i >= 0; i--) stack.push(list[i]);
        }
    }
    return false;
}

function rectForPoint(position) {
    const block = blockElementAt(position.blockIndex);
    if (!block) return null;
    // Find the text node containing `offset`, then use Range to
    // measure the DOM rect at that offset.
    let targetNode = null;
    let targetOffset = 0;
    walkTextNodes(block, (textNode, priorLen) => {
        const start = priorLen;
        const end = priorLen + textNode.data.length;
        if (position.offset >= start && position.offset <= end) {
            targetNode = textNode;
            targetOffset = position.offset - start;
            return true;
        }
        return false;
    });
    if (!targetNode) {
        // Empty block or offset past end — fall back to the block's
        // rect so the caret still shows up.
        const br = block.getBoundingClientRect();
        return {
            left: br.left,
            top: br.top,
            height: br.height || 16,
        };
    }
    try {
        const range = document.createRange();
        range.setStart(targetNode, Math.min(targetOffset, targetNode.data.length));
        range.setEnd(targetNode, Math.min(targetOffset, targetNode.data.length));
        const rects = range.getClientRects();
        if (rects.length > 0) {
            const r = rects[0];
            return { left: r.left, top: r.top, height: r.height };
        }
        const br = range.getBoundingClientRect();
        return { left: br.left, top: br.top, height: br.height || 16 };
    } catch {
        return null;
    }
}

function rectsForRange(anchor, focus) {
    // Normalize start/end (anchor may lie after focus).
    let start = anchor;
    let end = focus;
    if (
        anchor.blockIndex > focus.blockIndex ||
        (anchor.blockIndex === focus.blockIndex && anchor.offset > focus.offset)
    ) {
        start = focus;
        end = anchor;
    }
    const out = [];
    for (let bi = start.blockIndex; bi <= end.blockIndex; bi++) {
        const block = blockElementAt(bi);
        if (!block) continue;
        const blockStart = bi === start.blockIndex ? start.offset : 0;
        const blockEnd =
            bi === end.blockIndex ? end.offset : blockTotalTextLength(block);
        const rects = rectsForBlockRange(block, blockStart, blockEnd);
        for (const r of rects) out.push(r);
    }
    return out;
}

function blockTotalTextLength(block) {
    let n = 0;
    walkTextNodes(block, (textNode) => {
        n += textNode.data.length;
        return false;
    });
    return n;
}

function rectsForBlockRange(block, startOffset, endOffset) {
    if (endOffset <= startOffset) return [];
    let startNode = null;
    let startInner = 0;
    let endNode = null;
    let endInner = 0;
    walkTextNodes(block, (textNode, priorLen) => {
        const nodeStart = priorLen;
        const nodeEnd = priorLen + textNode.data.length;
        if (
            startNode === null &&
            startOffset >= nodeStart &&
            startOffset <= nodeEnd
        ) {
            startNode = textNode;
            startInner = startOffset - nodeStart;
        }
        if (
            endOffset >= nodeStart &&
            endOffset <= nodeEnd
        ) {
            endNode = textNode;
            endInner = endOffset - nodeStart;
            return true; // stop
        }
        return false;
    });
    if (!startNode || !endNode) return [];
    try {
        const range = document.createRange();
        range.setStart(startNode, Math.min(startInner, startNode.data.length));
        range.setEnd(endNode, Math.min(endInner, endNode.data.length));
        const list = range.getClientRects();
        const out = [];
        for (const r of list) {
            if (r.width > 0 && r.height > 0) {
                out.push({
                    left: r.left,
                    top: r.top,
                    width: r.width,
                    height: r.height,
                });
            }
        }
        return out;
    } catch {
        return [];
    }
}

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
    async signInAndOpen(userId, pageId) {
        // Test hook: awaits BOTH the login rebuild AND the openPage
        // in one call so Playwright doesn't race the click handler.
        // See tests/browser/vela-notion.spec.ts for the callers.
        await loginAs(userId);
        await router.navigate(`/page/${pageId}`);
        await new Promise((r) => setTimeout(r, 200));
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
    /**
     * Test hook — force a specific cursor / selection into the
     * current document's ephemeral state. Bypasses Lexical's own
     * selection API so a spec can deterministically assert a
     * peer-cursor renders at a known block+offset without
     * synthesizing DOM keyboard events (which Playwright + Lexical
     * combine to make flaky). Returns after the ephemeral debounce
     * fires so a caller can immediately assert on the wire.
     */
    async pushEphemeralForTests(local) {
        if (!currentDocId || !store) throw new Error("no doc mounted");
        const doc = store.document(currentDocId);
        doc.updateEphemeral(local);
        await new Promise((r) => setTimeout(r, 160));
    },
    /**
     * Test hook — snapshot the peers this tab renders as cursors
     * (self already filtered).
     */
    getPeerCursors() {
        return currentPeerCursors.map((p) => ({
            peerId: p.peerId,
            displayName: p.displayName ?? null,
            color: p.color,
            cursor: p.cursor,
            selection: p.selection,
        }));
    },
    /**
     * Test hook — colour lookup for a given peer id. Used to
     * verify determinism ("alice always renders as the same shade
     * across sessions").
     */
    colorFor(peerId) {
        return peerColor(peerId);
    },
    /**
     * Test hook — force a re-render of the overlay layer. Used
     * after synthetic viewport changes in specs.
     */
    forceRenderPeerCursors() {
        renderPeerCursors();
    },
};

boot().catch((err) => {
    console.error(err);
    setStatus(`boot failed: ${err?.message ?? String(err)}`);
});
