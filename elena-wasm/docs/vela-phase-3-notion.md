# Phase-3 Notion collaborative rewrite

**Status:** planning, 2026-08-08. Shipped 2026-08-09.
**Blocks:** [vela-strategy.md §3 Example 3 Notion](./vela-strategy.md#example-3-notion--linear--jira-style-application--later-phase-3)
**Depends on:** [rich-text A1](./vela-rich-text-editor.md) (shipped) + [A2](./vela-rich-text-editor.md) (shipped) + [B1](./vela-rich-text-editor.md) (shipped) + [D-013](./decisions.md#d-013) + [D-017](./decisions.md#d-017) + [D-018](./decisions.md#d-018)

## Preamble

Notion is the demo that puts A2 (editor) and B1 (CRDT-backed provider) together for **real-time collaborative editing**. This is the sixth Phase-3 rewrite and the first Vela demo that:

- runs genuine CRDT semantics in the browser — not a mock, not last-writer-wins — via [`loro-crdt`](https://www.npmjs.com/package/loro-crdt), the JS wasm binding of the same Loro library the `wasmos-crdt` Rust registry's default provider (`wasmos-crdt-loro-provider`) wraps. The two would sync bytes across the WIT boundary if a transport bridged them.
- composes rich-text authoring (A2), CRDT-backed persistence (via a new `@wasmos/rich-text-doc-loro`), policy-DSL gating (D-017), and cross-tab peer transport into one small app.
- makes cross-tab collaboration honest: two tabs signed in as different users editing the same page converge within a paint frame, presence indicators show peer identity, edit-mode is policy-gated.

**Cross-node peer transport (WebRTC / WebTransport per [D-010](./decisions.md#d-010)) is a future landing — explicitly not in this demo.** BroadcastChannel is same-origin-only. When a real overlay transport for `wasmos:crdt` lands, the same `wasmos:rich-text-doc-loro` package's `channel` option accepts a `BroadcastChannel`-shaped bridge (`postMessage` / `onmessage` / `close`) and the collaboration story extends across-machines without touching the demo.

## What a developer sees

Vite serves the demo on `:5320`. Five flows drive the app end-to-end:

1. **Sign in.** Three login buttons — alice (writer), bob (writer), carol (admin). Click alice; the auth badge updates to `alice · writer`. A workspace overview appears: page list on the left, empty right pane.

2. **Open a page.** Click `general-intro` in the sidebar. The right pane mounts a Vela block editor (A2) via `createEditor()` + `bindToDocument(editor, doc, { debounceMs: 150 })` against a `createLoroCrdtDocumentStore()` document. Initial state loads (a seeded Lexical `SerializedEditorState` JSON), the toolbar surfaces. Type; every keystroke debounces into a Loro update via `apply-patch`.

3. **Two-tab collab.** Open a second browser tab pointing at the same URL. Sign in as bob. Open the same page. Both tabs' editors are now mounted against `LoroDoc` instances of the same document, wired to the same `BroadcastChannel(channelName)` (workspace-scoped: `wasmos-notion:engineering-team`). Alice types "Hello from Alice" in tab 1. Within a paint frame, tab 2's editor renders the same paragraph. Bob edits below it; tab 1 sees it converge. Concurrent conflicting edits (both peers modify the same paragraph simultaneously) resolve via Loro's CRDT semantics — both tabs settle on the same final state.

4. **Presence sidebar.** A strip at the top of the right pane shows a colored dot + display name for each active peer. Alice's dot goes green when she signs in; bob's appears when he joins. Presence heartbeats every 5s; entries expire after 15s of silence. The current peer is filtered from the render (a user doesn't see themselves as a "peer").

5. **Admin-only page.** Alice tries to open `runbook-onboarding`. Policy denies edit; the editor renders read-only (toolbar hidden, contenteditable off), a note reads "admin-only — request edit access". Sign out and sign in as carol (admin); the toolbar returns and edits flow normally.

## Components

Every dependency is shipped:

- **`@vela/rich-text`** (A2, shipped 2026-08-09) — the block editor.
- **`@wasmos/rich-text-doc`** (A1, shipped 2026-08-09) — the interface every provider satisfies.
- **`@wasmos/rich-text-doc-loro`** (**new in this landing**) — the browser-side Loro-backed provider satisfying `RichTextDocStore`. Wraps `loro-crdt`'s `LoroDoc`; each document has a `state-map: LoroMap` whose `"lexical-json"` key holds the Lexical JSON. `apply-patch` sniffs the payload: leading `{` → Lexical JSON (`stateMap.set("lexical-json", json)`); leading `LORO`-magic → raw Loro update (`doc.import(bytes)`). Cross-tab fan-out via `BroadcastChannel(channelName)` — every local update fires `subscribeLocalUpdates` → posts `{type:"update", docId, bytes}` to the channel; incoming messages call `doc.import(bytes)`; state extract + fan out to subscribers.
- **`@wasmos/dataset`** (shipped 2026-08-08) — page metadata (title / owner / permissions).
- **`@vela/reactive`** — reactive cells derived from the editor's `stateCell()` and the store's presence mirror.
- **`@vela/auth-reactive`** + fake `AuthRuntime` — three hardcoded users (alice / bob / carol) satisfying the `{ getPrincipal, subscribe }` shape.
- **`@vela/router`** — routes: `/` (workspace) + `/page/:id` (editor).
- **D-017 policy DSL mirror** — hand-authored JS evaluator matches `policy/notion.policy`. Same seam vela-github-viewer + vela-chat use.

## Data model

Seed fixture under `examples/vela-notion/seed/`:

- **`users.json`** — three users: alice (`writer`), bob (`writer`), carol (`admin`). Same `{ id, display_name, role }` shape vela-chat uses.
- **`workspaces.json`** — one workspace: `engineering-team`.
- **`pages.json`** — four pages:
  - `general-intro` (owner: alice, editors: [alice, bob, carol])
  - `q3-planning` (owner: alice, editors: [alice, bob])
  - `runbook-onboarding` (owner: carol, editors: [] — admin-only)
  - `notes-carol` (owner: carol, editors: [carol])
- **`page-permissions.json`** — mapping user → page → role (editor / viewer).
- **`documents.json`** — Lexical `SerializedEditorState` JSON for each page's initial content (a paragraph or two of seed prose).

Loader in `src/demo-data.mjs` (the vela-chat / vela-github-viewer / vela-kanban precedent — small ES module that reads the JSONs and builds an in-memory dataset).

## Policy

`examples/vela-notion/policy/notion.policy`:

```
policy "notion" version "0.1.0" {
    # Anyone in the viewer list, or an admin, can read a page.
    allow page.read(page)
        if principal.id in page.viewers
        or principal.role == "admin"

    # Only editors (or admins) can edit.
    allow page.edit(page)
        if principal.id in page.editors
        or principal.role == "admin"
}
```

Deny-overrides-allow; unmatched requests are denied (fail-closed). The JS mirror lives in `src/main.mjs`; the `.policy` file is the source of truth. When `@vela/policy`'s `compileToJs(source)` seam lands, the JS mirror is replaced by a compiled-record consumer.

## Success criteria

The demo is done when:

1. **Same-page edit in two tabs converges within a paint frame.** Alice types in tab 1; tab 2's editor renders the same content within one paint frame (measured by `requestAnimationFrame` after the last keystroke fires; the Playwright spec asserts equality of the two tabs' `editor.stateCell().get()` after a paint frame delay).
2. **Presence sidebar shows peer counts correctly.** When two tabs are open (alice + bob), each tab's presence sidebar shows the OTHER peer (self is filtered). Sign out one tab; the presence entry ages out within `presenceTimeoutMs` (15s).
3. **Admin-only page rejects non-admin edit.** Alice opening `runbook-onboarding` sees a read-only editor (`editor.isEditable() === false`, toolbar hidden). Signing in as carol restores edit mode.
4. **CRDT converges under concurrent conflicting edits.** Both tabs write concurrent edits before any BroadcastChannel round-trip; after the round-trips settle, both tabs' `editor.stateCell().get()` are byte-identical (Loro converges deterministically).

## Non-goals

- **No offline / reconnect handling.** Phase C landing when a durable transport lands. If a tab is closed and reopened, it pulls the current state from any active peer via a `snapshot-request` message on the channel, but there's no offline-write queue.
- **No cross-node peer sync.** Same-origin cross-tab only; cross-node requires a real overlay transport (WebRTC / WebTransport per D-010) that hasn't shipped.
- **No version history / time-travel.** Loro internally maintains an oplog, but the demo doesn't expose it. A follow-up would surface `doc.checkout(frontiers)` under a "history" pane.
- **No comments / suggestions / threaded replies.** A future Notion-shape landing layers comments on top of the block registry; not this demo's scope.
- **No rich embeds beyond A2's shipped block types.** Paragraph / heading / list / quote / code / image / embed / callout / hr; nothing new here.
- **No search across pages.** The workspace sidebar is a flat list; a search box is a follow-up.

## Design note

**The `loro-crdt` browser package is honest CRDT semantics.** It's not a mock, not last-writer-wins at the store layer, not a JS-emulated approximation. It IS the same Loro library the sibling `wasmos-crdt-loro-provider` Rust crate wraps — bytes generated by one side are consumable by the other side. The two providers would sync across the WIT boundary if a transport bridged them (which is exactly what a future WebRTC / WebTransport landing enables per [D-010](./decisions.md#d-010)).

The demo composition is:

```
+-----------+     BroadcastChannel     +-----------+
| tab 1 doc |<------------------------>| tab 2 doc |
+-----------+                          +-----------+
     |                                       |
     v                                       v
+-----------------+                +-----------------+
| Vela editor A2  |                | Vela editor A2  |
+-----------------+                +-----------------+
```

Two tabs, two `LoroDoc` instances, one `BroadcastChannel`. Each local edit fires `LoroDoc.subscribeLocalUpdates(bytes)` — the store posts the bytes to the channel; the receiving tab calls `doc.import(bytes)`; the state extract fans to that tab's subscribers; the editor's `bindToDocument` reads the extracted state on the next subscribe tick. The whole loop happens in a microtask cycle.

Where the composition falls short of production Notion:

- Presence is single-workspace, not per-page. Every page in a workspace shares the same presence map. A production surface would slice by "who has this page open".
- The `serialized-state` on the wire is the whole Lexical JSON, not a Loro delta. The Loro side handles convergence, but the wire payload is the entire post-edit state. Small documents (a few paragraphs) tolerate this; a real editor would prefer to ship Loro update bytes as the patch. The `apply-patch` sniff-and-branch supports both; the demo just uses JSON because that's what the shipped A2 editor emits.
- No editor-cursor presence — the A2 editor doesn't yet expose caret position via `stateCell`. A follow-up wires `LoroEphemeralStore` for per-peer caret + selection markers.

None of these gaps are semantic — they're each a small follow-up that layers on the shipped composition.

## Cross-links

- [vela-strategy.md §3 Example 3 Notion](./vela-strategy.md#example-3-notion--linear--jira-style-application--later-phase-3) — the strategy target.
- [vela-rich-text-editor.md](./vela-rich-text-editor.md) — the two-phase editor plan; row B2 is this landing.
- [vela-phase-3-cms.md](./vela-phase-3-cms.md) — the parallel Phase-3 rewrite (single-user CMS via the same A2 editor).
- [`@wasmos/rich-text-doc-loro`](../packages/rich-text-doc-loro/) — the browser CRDT provider (new in this landing).
- [`crates/wasmos-rich-text-doc-crdt/`](../crates/wasmos-rich-text-doc-crdt/) — the Rust-side B1 provider using the same underlying Loro library.
- [D-017 policy DSL](./decisions.md#d-017) — the per-page edit grant.
- [D-010 substrate](./decisions.md#d-010) — the cross-node transport landing that unlocks cross-machine collab.
