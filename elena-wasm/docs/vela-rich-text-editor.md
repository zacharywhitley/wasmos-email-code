# Rich-text editor — architectural plan

**Status:** planning, 2026-08-08. Rows A1 + A2 + B1 + B2 shipped 2026-08-09.
**Blocks:** [vela-strategy.md §3 Example 3 Notion](./vela-strategy.md#example-3-notion--linear--jira-style-application--later-phase-3), [Example 5 CMS](./vela-strategy.md#example-5-cms--later-phase-3)
**Depends on:** [D-013](./decisions.md#d-013), [D-014](./decisions.md#d-014), [D-015](./decisions.md#d-015), [D-016](./decisions.md#d-016), [D-017](./decisions.md#d-017), [D-018](./decisions.md#d-018), [D-019](./decisions.md#d-019)

## Preamble

A block-based rich-text editor is the load-bearing gap between Vela's current infrastructure and the Notion + CMS Phase-3 rewrites. Both apps' essence is "author structured content collaboratively"; neither is achievable without it. This doc scopes the landing across two phases (Phase A single-user, Phase B collaborative), picks the underlying library, defines the WIT boundary, and enumerates what composes cleanly with existing Vela infrastructure vs what needs new work.

## Library choice — Lexical

Comparison of the five candidates evaluated:

| Library | Size (gzip) | Framework | Model | License | Verdict |
|---|---|---|---|---|---|
| **Lexical** (Meta) | ~50 KB core | vanilla + React adapter | node tree | MIT | **choice** |
| ProseMirror | ~80 KB | vanilla | schema tree | MIT | second choice; canonical but heavier + more ceremony |
| TipTap | ~90 KB | wraps ProseMirror; framework wrappers | ProseMirror schema | MIT | ProseMirror wrapper — inherits its size |
| Slate | ~30 KB | React only | JSON tree | MIT | React lock-in violates Vela tier-1 constraint |
| Custom | 500-2000 LOC | vanilla | free | — | rejected: contenteditable / IME / undo edge cases are notoriously hard; not our value-add |

**Lexical wins** because it has a vanilla core (no React lock-in), a block-model-native node tree (matches Notion's essence), a well-defined serialization shape (`SerializedEditorState` JSON), an SSR-safe boot story, and reasonable bundle size. Extensible via `LexicalNode` subclasses for custom blocks (image / embed / code / poll / callout). Actively maintained by Meta; MIT licensed.

Framework adapters (React / Vue / Svelte / Angular) are *downstream* of the Vela-shipped vanilla core, mirroring [D-007](./decisions.md#d-007)'s framework-adapter fit tiers pattern.

## Two-phase scope split

### Phase A — single-user editing (unblocks CMS)

Ships a working editor with document state, block types, serialization, and persistence. No collaborative editing. This is enough to build a functioning CMS (author writes, saves, publishes) and enough to build a single-user Notion (personal notes / journal).

### Phase B — real-time collaboration (unblocks multi-user Notion)

Adds a CRDT-backed provider of `wasmos:rich-text-doc` so multiple viewers can edit the same document concurrently. Phase A's WIT interface stays the same; Phase B ships a new provider that satisfies the same contract by delegating persistence to the WasmOS-side CRDT service.

**The CRDT service is `wasmos:crdt@0.1.0`, shipped by [`~/git/wasmos-crdt`](../../wasmos-crdt/README.md)** — a provider-neutral capability with four registered backends (Loro / yrs / Automerge / rust-crdt) picked at runtime by the host `ProviderRegistry`. It exposes a `doc` resource with `apply-delta` / `export-state` / `export-delta-since` / `state-vector` / `take-pending-changes` — exactly the sync-engine primitives Phase B needs. Provider-neutral WIT means we don't pin Vela to any one CRDT library; consumers pick per-document via `doc-config.provider-id` or let the resolver pick.

The two phases share the same `wasmos:rich-text-doc` WIT interface — Phase B doesn't rewrite Phase A, it ships an alternative provider whose `apply-patch` opaque bytes carry `wasmos:crdt` `export-delta-since` output rather than Lexical `SerializedEditorState` deltas. The A1 landing's design commitment to opaque `patch = list<u8>` at the WIT layer was chosen for exactly this reason.

Two provider shapes are viable for B1; the design call happens at landing time:

- **(1) `wasmos:crdt`-backed provider of `wasmos:rich-text-doc`.** The editor keeps binding to `wasmos:rich-text-doc` in both single-user and collab modes. In collab mode the provider is CRDT-backed instead of dataset-backed; the editor is unaware. Simpler; keeps A2 unchanged. Loses the character-level operation semantics `wasmos:crdt`'s `text-ops` sub-interface exposes (patches remain opaque).
- **(2) Editor binds directly to `wasmos:crdt/doc` in collab mode.** Lexical's node tree maps onto `wasmos:crdt`'s `tree-ops` + `text-ops` sub-interfaces; the editor gets character-level merge semantics for text runs and structural merge semantics for the block tree. Richer; couples the editor to CRDT-shape thinking. A2 gains a second mount adapter for the direct binding.

Recommendation lands at B1 based on how much the CMS demo's editing feel benefits from character-level ops. If shipping the simpler (1) first proves out the composition, (2) can layer on later as a `wasmos:rich-text/editor-collab` sub-package.

## The WIT boundary — `wasmos:rich-text-doc`

The editor's DOM-facing interaction (contenteditable, selection, IME) stays JS-side — same reasoning as [`@vela/code-render`](../packages/code-render/) (shipped 2026-08-09): the editing surface is contenteditable + browser APIs, no benefit crosses a WIT ABI.

The document STATE is different. It's serializable, subscribable, and composes with dataset writes + blob-store attachments + policy DSL gates + cross-doc sync. A `wasmos:rich-text-doc@0.1.0` interface exposes:

```
package wasmos:rich-text-doc@0.1.0;

interface rich-text-doc {
    type document-id = string;
    type patch = list<u8>;               // serialized state-delta; opaque at WIT layer
    type serialized-state = list<u8>;    // canonical Lexical SerializedEditorState JSON, UTF-8 encoded

    record document-metadata {
        id: document-id,
        title: string,
        created-at-ms: u64,
        updated-at-ms: u64,
        updated-by: string,               // principal id
    }

    variant doc-error {
        not-found(document-id),
        permission-denied(document-id),
        conflict(document-id),            // optimistic-concurrency failure
        invalid-patch(string),
        internal(string),
    }

    resource document {
        constructor(id: document-id);
        get-metadata: func() -> result<document-metadata, doc-error>;
        load: func() -> result<serialized-state, doc-error>;
        apply-patch: func(patch: patch, expected-version: option<u64>) -> result<u64, doc-error>;
        subscribe: func() -> subscription;
    }

    resource subscription {
        next: func() -> result<patch, doc-error>;
        close: func();
    }

    list-documents: func() -> result<list<document-metadata>, doc-error>;
    create-document: func(title: string) -> result<document-metadata, doc-error>;
}
```

The reference implementation is dataset-backed: documents are rows in a `documents` table (`id`, `title`, `serialized_state`, `version`, `created_at_ms`, `updated_at_ms`, `updated_by`), and `apply-patch` is an `update` with optimistic-concurrency version check. Patches fan through `subscribe`.

## Components

### `@vela/rich-text` — the JS editor package

- Wraps Lexical's vanilla core.
- Registers Vela-standard block types: `paragraph`, `heading` (h1-h4), `bullet-list` / `ordered-list` + `list-item`, `quote`, `code` (with `@vela/code-render` for syntax highlight), `image` (via `wasmos:blob-store`), `embed` (structured embed for links / videos / PDFs), `callout` (Notion-style aside), `divider`.
- Serialization: canonical Lexical `SerializedEditorState` JSON as source of truth; `serializeToMarkdown()` / `serializeToHtml()` as export helpers.
- Reactive integration: `editor.stateCell()` returns a `@vela/reactive` `ReadonlyCell<SerializedEditorState>` that fires on every accepted change. Consumers derive from this for word-count / auto-save / dirty-flag / policy checks.
- Doc-persistence adapter: `bindToDocument(editor, doc)` where `doc` is a `wasmos:rich-text-doc` `document` handle — every editor state change becomes an `apply-patch` call; every incoming patch (from `subscribe`) becomes an editor state merge.

### `crates/wasmos-rich-text-doc` — Rust reference implementation

- Dataset-backed persistence: reuses `wasmos-dataset-duckdb` — documents are DuckDB rows.
- `apply-patch` opens a transaction, checks the current version against `expected-version`, updates the row, bumps version, fans a delta through subscribers.
- Blob-store integration: images / embeds reference blob keys; the `document` resource surfaces the referenced blobs (via `wasmos:blob-store`) so a garbage collector knows what's live.

### `@wasmos/rich-text-doc` — JS package mirroring the WIT

- Same shape as `@wasmos/dataset` / `@wasmos/blob-store` — WIT-generated bindings + a small `createMockDocumentStore()` for demos.

## The capability graph

Read top-down; each `?` is a D-013 mount-time capability + D-017 policy DSL gate.

```
Editor mount
  |
  ├── (identity check via wasmos:auth) — authenticated?
  |
  ├── Policy DSL: require role != null (or per-document ACL)
  |
  ├── wasmos:rich-text-doc.create-document | list-documents | get(id)
  |     └── D-013 grant: rich-text-doc-read on the document namespace
  |
  ├── ? Policy DSL: require canEdit(document) (from a policy rule)
  |     └── D-013 grant: rich-text-doc-write on the document
  |     └── Editor gains write-mode; without it, view-only
  |
  ├── wasmos:blob-store.put | get — for image blocks
  |     └── D-013 grant: blob-store-write on the document's blob namespace
  |
  └── (Phase B) wasmos:crdt/doc — real-time collaboration
        └── D-013 grant: crdt-doc on the document's CRDT namespace
        └── ProviderRegistry picks backend (Loro / yrs / Automerge / rust-crdt) or manifest pins one
        └── Every peer's edits arrive via take-pending-changes → editor state merge
        └── D-015 identity attaches doc-config.peer-id (persistent per-user)
```

A viewer whose grant is revoked mid-session ([D-013 revocation channel](./decisions.md#d-013), shipped 2026-08-08) sees the editor drop to view-only or unmount cleanly.

## Composition with existing Vela infrastructure

Every dependency is already shipped:

- **`wasmos:dataset` writes** (shipped 2026-08-08) — documents are dataset rows; patches are `update` calls with optimistic concurrency via the `version` column.
- **`wasmos:blob-store`** (shipped 2026-08-08) — image + embed + attachment persistence.
- **`wasmos:crdt@0.1.0`** (sibling repo [`~/git/wasmos-crdt`](../../wasmos-crdt/README.md)) — provider-neutral CRDT capability with four registered backends (Loro / yrs / Automerge / rust-crdt); host `ProviderRegistry` picks per document. Design commits: doc + typed sub-interfaces + change-event subscription + state-vector-based sync + explicit provider-mismatch typing across backends. Composes with the [D-010](./decisions.md#d-010) continuity substrate via `export-state`.
- **D-017 policy DSL** — per-document permissions (`allow document.edit(doc) if principal.id == doc.owner_id or principal.role == "admin"`).
- **`@vela/reactive`** — `editor.stateCell()`, `derive` word-count / dirty-flag / etc.
- **`@vela/reactive/cross-doc`** — cross-tab sync for the "same doc open in two tabs" case (Phase A). Phase B replaces this with the WasmOS `wasmos:crdt` sync path.
- **`@vela/router`** — per-document URLs (`/docs/:id`).
- **`@vela/auth-reactive`** — principal cell for the "who's editing" byline + policy-gated view/edit mode.
- **`@vela/code-render`** (shipped 2026-08-09) — the `code` block delegates rendering to `highlight()`.
- **[D-008 SSR](./decisions.md#d-008)** — server render initial document state; hydrate on the client. Editor's node-tree serialization is SSR-safe (Lexical's core exposes the render pipeline).
- **D-013 mount-time capabilities + revocation channel** — enforce edit grants; revoke mid-session tears down cleanly.

Nothing on the critical path requires new infrastructure beyond `wasmos:rich-text-doc` + the editor package itself. The Phase-B collab provider composes existing `wasmos:crdt` — no new CRDT algorithm work in this project.

## Landing sequence

| # | Landing | Depends on | Rough size | Status |
|---|---|---|---|---|
| A1 | `wasmos:rich-text-doc` WIT + `crates/wasmos-rich-text-doc` reference (dataset-backed) + `@wasmos/rich-text-doc` JS mock | shipped dataset + blob-store | large — WIT + Rust + JS + tests | **Shipped 2026-08-09** (31 Rust tests, 39 vitest cases; see [PLAN.md §14.11](../PLAN.md)) |
| A2 | `@vela/rich-text` package (Lexical wrapper + block registry + serialization + doc-persistence adapter) | A1 | large — new package + tests | **Shipped 2026-08-09** (70 vitest cases across editor / nodes / doc-adapter / serialization; ~122 KB gzipped shell + editor + one document with Shiki base; see [PLAN.md §14.13](../PLAN.md) + [`examples/vela-rich-text-demo/`](../examples/vela-rich-text-demo/) on `:5318`) |
| A3 | CMS Phase-3 rewrite (`examples/vela-cms/`) — the visible proof | A1 + A2 | medium — demo app + Playwright | **Shipped 2026-08-09** (article list + block editor + drag-drop image upload + publish workflow on `:5319`; ~130 KB gzipped main chunk; see [`docs/vela-phase-3-cms.md`](./vela-phase-3-cms.md)) |
| B1 | `wasmos:crdt`-backed provider of `wasmos:rich-text-doc` + guest bindings to the sibling [`wasmos-crdt`](../../wasmos-crdt/README.md) capability | A1 | large — sibling-capability integration + provider crate + JS side | **Shipped 2026-08-09** ([`crates/wasmos-rich-text-doc-crdt/README.md`](../crates/wasmos-rich-text-doc-crdt/README.md); 35 Rust tests) |
| B2 | Notion-shaped Phase-3 rewrite (`examples/vela-notion/`) — multi-user collab demo | A1 + A2 + B1 | medium — demo app + Playwright | **Shipped 2026-08-09** ([`docs/vela-phase-3-notion.md`](./vela-phase-3-notion.md); [`examples/vela-notion/`](../examples/vela-notion/) on `:5320`; 26 vitest cases in the new `@wasmos/rich-text-doc-loro` package) |

Cadence: land A1 first (unblocks both A2 and B1). A2 in parallel with B1 possible. A3 requires A2; B2 requires A2 + B1.

**Row B2 shipped 2026-08-09.** [`examples/vela-notion/`](../examples/vela-notion/) composes A2's editor + a new browser-side Loro-backed provider ([`@wasmos/rich-text-doc-loro`](../packages/rich-text-doc-loro/), shipped as part of this landing) satisfying `wasmos:rich-text-doc`. The Loro-backed browser store wraps [`loro-crdt`](https://www.npmjs.com/package/loro-crdt) — the same Loro library the sibling `wasmos-crdt` Rust registry's default provider wraps; bytes generated by one side are consumable by the other side (though no transport bridges them today). Cross-tab peer transport via `BroadcastChannel`; **cross-node peer transport (WebRTC / WebTransport per [D-010](./decisions.md#d-010)) remains a Phase-C landing.** The `createLoroCrdtDocumentStore({ channel })` seam accepts a `BroadcastChannel`-shaped bridge (`postMessage` / `onmessage` / `close`), so wiring a real overlay is a plumb-in rather than a rewrite. The demo covers four success criteria: (i) same-page edit in two tabs converges within a paint frame; (ii) presence sidebar shows peer counts correctly; (iii) admin-only page rejects non-admin edit; (iv) CRDT converges under concurrent conflicting edits. 26 vitest cases in the new package. Serialized-state on the wire is the whole Lexical JSON extracted from a `LoroMap` root container; `apply-patch` sniff-and-branch supports both JSON payloads (Lexical's canonical) and raw Loro update bytes (future landings that ship deltas rather than snapshots). Non-goals in this landing: offline / reconnect handling, cross-node peer sync, version history / time-travel, comments / suggestions. ~~Editor-cursor presence~~ — **shipped as a follow-up 2026-08-09** via `LoroEphemeralStore` (opt-in `enableEphemeral: true` on `createLoroCrdtDocumentStore`; Notion demo renders per-peer cursor bars + selection highlights as DOM overlays with deterministic per-peer colors). See [`docs/vela-phase-3-notion.md`](./vela-phase-3-notion.md) for the full plan doc + [`examples/vela-notion/README.md`](../examples/vela-notion/README.md) for the walkthrough.

**Row B1 shipped 2026-08-09.** `crates/wasmos-rich-text-doc-crdt/` (new sibling crate to `wasmos-rich-text-doc/`) provides `CrdtBackedStore` — a second implementation of the same `RichTextDoc` trait A1 landed, but with per-document persistence delegated to a `wasmos_crdt_provider::CrdtDocument` handle opened through a `wasmos_crdt_registry::CrdtRegistry`. Sibling checkout at `~/git/wasmos-crdt` required; path-dep pattern mirrors `wasmos-vela-substrate` → `wasm-continuity` and `identity-passkeys` → `passkey-server`. Default provider is Loro (registered `RankHint::Prefer`); callers override per-document via `DocConfig::provider_id` or hand in a wider registry via `CrdtBackedStore::from_registry`. Patches on the WIT wire remain opaque `list<u8>` — A1's design commitment held — and carry `wasmos:crdt`'s framed delta bytes (`WMCRDT01`-magic + provider-id + provider-native payload). The `wasmos_rich_text_doc::SubscribeMessage` enum and a new `Subscription::from_broadcast_receiver` public constructor are the only additive changes to A1; the reference `DatasetBackedStore` is unaffected. 35 Rust tests (27 store integration + 8 error-mapping unit). JS side deferred pending a browser transport for `wasmos:crdt` — `@wasmos/rich-text-doc`'s `createInMemoryDocumentStore` continues to fill the JS demo/test story. See `crates/wasmos-rich-text-doc-crdt/README.md` for the sibling checkout requirement + the error-projection table.

**Row A1 shipped 2026-08-09.** `wit/deps/wasmos-rich-text-doc/rich-text-doc.wit` defines the `wasmos:rich-text-doc@0.1.0/rich-text-doc` interface (two resources — `document` + `subscription` — plus `list-documents` / `create-document` / `delete-document`). Sibling top-level world in `elena-wasm:worlds@0.1.0/rich-text-doc`. `crates/wasmos-rich-text-doc/` provides the `RichTextDoc` trait + `DatasetBackedStore` reference wrapping `wasmos_dataset_duckdb::DuckDbDataset`; documents live as rows in a `rich_text_documents` DuckDB table with an optimistic-concurrency `version` column and per-document `tokio::sync::broadcast` fan-out. `packages/rich-text-doc/` provides the `@wasmos/rich-text-doc` JS package with a `RichTextDocStore` interface, an in-memory reference (`createInMemoryDocumentStore`), and a `subscribeWithCallbacks` adapter. `list-documents` (not `list`) mirrors the blob-store `list-blobs` precedent — `list` is a WIT reserved keyword. Patch bytes are opaque at the WIT layer so a Phase B CRDT-backed provider can carry `wasmos:crdt` `export-delta-since` bytes over the same wire (see "Two-phase scope split §Phase B" for the sibling-capability composition).

**Row A3 shipped 2026-08-09.** `examples/vela-cms/` (`@wasmos/example-vela-cms`) — Phase-3 CMS end-to-end demo on `:5319`. First landing that composes ALL FOUR authoring-infrastructure landings in one shell: `@vela/rich-text` (A2) + `@wasmos/rich-text-doc` (A1) + `@wasmos/blob-store` + the D-018 write-side `@wasmos/dataset` `apply` verb. Four routes (`/`, `/articles/:slug`, `/edit/:articleId`, `/new`); article-list view splits into Drafts + Published sections gated by the D-017 policy mirror (`cms.policy`'s four rules: `article.read`, `article.edit`, `article.create`, `article.publish`); edit view mounts the editor via `bindToDocument(editor, doc, { debounceMs: 500 })` with a save-indicator that ticks past `v0` after each accepted write; drag-drop image uploads POST bytes into blob-store under `articles/<id>/<uuid>.<ext>` keys and insert an `ImageNode` referencing the returned key; publish flushes pending edits then `apply()`s an `update` on `articles.status`; read view mounts the same editor with `editable: false`, no `bindToDocument`, just `deserialize(state)` after `document.load()`. Seed fixture: 3 users (alice + bob authors, carol reader), 5 articles (2 published + 3 drafts across both authors), 3 categories, 5 canonical `SerializedEditorState` documents (one per article; `doc-002` exercises every block type — heading, paragraph, list, quote, code, callout, image, horizontal-rule), 2 hero PNG blobs. Bundle: **130 KB gzipped** main index chunk (well under the plan's ≤180 KB budget); the Lexical core + Lexical plugins + Vela block registry + Shiki base together dominate the chunk, matching what A2's rich-text-demo measured (122 KB) plus ~8 KB for the article-list + read-view + edit-view scaffolding + three-table dataset provider + policy mirror + drag-drop handler. Playwright spec `tests/browser/vela-cms.spec.ts` walks the golden path: mount as alice → new-article → editor mount → insert heading + paragraph → auto-save fires past `v1` → seed image via the `__velaCms.putSeedImage` hook → publish → article visible at `/articles/:slug` → sign in as carol → drafts section hidden → click-through renders read-only content (`editor.isEditable() === false`). Direct-drag-drop synthetic-DataTransfer path is exercised by hand at `localhost:5319`; the spec drives the same underlying `blobStore.put` + `$createImageNode` insertion via the test hook per the standard cross-engine caveat. See [`docs/vela-phase-3-cms.md`](./vela-phase-3-cms.md) for the plan doc and [`examples/vela-cms/README.md`](../examples/vela-cms/README.md) for the walkthrough.

**Row A2 shipped 2026-08-09.** `packages/rich-text/` (`@vela/rich-text`) wraps Lexical's vanilla core with the Vela block registry + reactive bridge + doc-persistence adapter. `createEditor(rootEl, options?)` returns a `VelaEditor` whose surface is `stateCell()` / `serialize()` / `serializeToMarkdown()` / `serializeToHtml()` / `deserialize()` / `loadFromMarkdown()` / `setEditable()` / `dispose()` + a `.lexical` escape hatch (documented per §"Design calls to make at landing time" — exposed with a "this locks callers to Lexical's API" caveat). Block registry: paragraph (built-in `ParagraphNode`), heading h1-h4 (`@lexical/rich-text` `HeadingNode`), list bullet/ordered/check (`@lexical/list` `ListNode` + `ListItemNode`), quote (`@lexical/rich-text` `QuoteNode`), native code (`@lexical/code` `CodeNode` for in-place tokens), Vela code block (custom `CodeBlockNode` DecoratorNode wired to `@vela/code-render`'s `highlight()` via an ambient hook), image (custom `ImageNode` DecoratorNode wired to `@wasmos/blob-store` `get()` via an ambient loader — blob-store key as data attribute, initial data URL for the first paint per §"Design calls"), embed (custom `EmbedNode` for link/video/PDF + arbitrary kinds), callout (custom `CalloutNode` ElementNode — Notion-style aside with icon + color role), horizontal rule (custom `HorizontalRuleNode` DecoratorNode). `bindToDocument(editor, doc, { debounceMs: 500 })` lives in the doc-adapter (per §"Design calls" — auto-save debounce is a persistence concern, configurable per binding); on `DocumentConflictError` the adapter reloads-and-retries once; echoes of our own writes are filtered by fingerprint match on the stringified bytes; `handle.flush()` forces the pending debounce; `handle.dispose()` cancels timer + closes subscription + unsubscribes from the state cell. 70 vitest cases across `src/editor.test.ts` (18) + `src/nodes.test.ts` (39 — every block type: create + insert + serialize + deserialize + HTML export) + `src/doc-adapter.test.ts` (13 — initial load / debounced write / conflict retry / echo filter / dispose) + `src/serialization.test.ts` (11 — structural HTML render + Markdown export round-trip on lossless block types). `examples/vela-rich-text-demo/` (`@wasmos/example-vela-rich-text-demo`) — worked example on `:5318`, full-page editor + live sidebar rendering the reactive `stateCell()` JSON. Main bundle 388 KB / **122 KB gzipped** (Lexical core + all Lexical plugins + `@vela/rich-text` + code-render core) — slightly over the plan's <=100 KB gzipped target for success criterion #5. The 2026-08-09 `@vela/code-render` fine-grained-bundle follow-up switched to `shiki/core` + explicit `bundledLanguages` / `bundledThemes` from `shiki/langs` + `shiki/themes` and added `preloadLanguages` / `preloadThemes` escape hatches — the shell was already close to fine-grained because Shiki 1.29's default `bundledLanguages` map already lazy-splits grammars, so the follow-up drops the shell by ~0.3 KB (388.0 KB → 387.6 KB raw / 122.3 KB → 122.0 KB gzip). The remaining tail is `@lexical/code` (which pulls PrismJS + 15 pre-loaded grammars synchronously) + the Lexical plugin suite, not Shiki. Further shell reduction requires trimming `@lexical/code` from the default block registry or hoisting Lexical plugins behind lazy routes — both are follow-up landings. Phase B provider work (row B1) + CMS Phase-3 rewrite (row A3) are the follow-up landings; A3 depends only on A1 + A2 (this landing).

Roughly 5-8 focused agent runs for Phase A + CMS demo. Another 3-5 for Phase B + Notion demo.

## Success criteria

**Phase A** is done when:

1. `@vela/rich-text` mounts an editor, honors keyboard shortcuts (bold / italic / code / heading / list / quote), and persists to a `wasmos:rich-text-doc` document.
2. Image blocks upload via `wasmos:blob-store` (drag-drop or paste); code blocks render via `@vela/code-render`.
3. CMS demo (`examples/vela-cms/`) runs end-to-end: author writes an article with images + code blocks, saves, previews via SSR, publishes; a viewer without the edit role sees view-only mode.
4. Cross-tab sync via `@vela/reactive/cross-doc` — same doc open in two tabs shows changes within a paint frame (last-writer-wins; conflict-resolution is Phase B).
5. Bundle size for editor + one document ≤ 100 KB gzipped (Lexical's floor + Vela wrapping + code-render for code blocks). **Status:** rich-text-demo shell measures 122 KB gzip after the 2026-08-09 `@vela/code-render` fine-grained-bundle landing (Shiki core + `bundledLanguages` / `bundledThemes` stubs + Oniguruma engine bootstrap, WASM binary + language grammars + themes lazy-chunked). The ~22 KB over budget is `@lexical/code` + PrismJS + the other Lexical plugins — trimming those is the follow-up landing after A3 / A2 shipped.

**Phase B** is done when:

1. Two users editing the same document see each other's changes in real time via Yjs CRDT sync.
2. Cursor + selection presence indicators (like `<vela-chat>`'s typing indicator, but continuous).
3. Notion demo (`examples/vela-notion/`) runs end-to-end: two-user collaborative editing on shared documents with per-document permissions.
4. Offline authoring works: edits queue locally, sync when the peer/store reconnects.

## Explicit non-goals

- **Version history / undo across sessions.** Ephemeral in-editor undo/redo only. Time-travel is a future landing.
- **Comments / suggestions / track changes.** Follow-ups after Phase B.
- **Rich embeds beyond image + video + link-unfurl.** Structured embeds are a plugin surface; a "type X embed" landing sits on top of the block registry.
- **Non-CRDT collaboration** (operational transform / server-authoritative reconciliation). CRDT is the right shape for this problem; OT is not on any Vela roadmap.
- **Multi-language RTL / bidi.** Phase C or later; Lexical has some support but hardening is a distinct effort.

## Design calls to make at landing time (not now)

- Whether to expose Lexical's `NodeMap` shape at the Vela package's public surface or hide it entirely behind a Vela-shaped abstraction. Hiding is more Vela-shaped but locks out consumers who want to extend with custom Lexical nodes; exposing invites tight coupling. Recommended: expose but document as an escape hatch.
- Whether image blocks embed the blob-store key as a data attribute or resolve to a data URL at render time. First is share-safe; second is offline-safe. Probably: attribute for the block, data URL for the initial paint.
- Where the auto-save debounce lives (editor package? doc-adapter? consumer?). Recommended: doc-adapter, configurable via `bindToDocument(editor, doc, { debounceMs: 500 })`.
- **Phase B provider shape (see §Phase B "Two provider shapes are viable"):** (1) `wasmos:crdt`-backed provider of `wasmos:rich-text-doc` (opaque patches; simpler) vs (2) editor binds directly to `wasmos:crdt/doc` in collab mode (character-level ops via `text-ops`; richer). Recommended: land (1) first; layer (2) as a `wasmos:rich-text/editor-collab` sub-package if the CMS demo's editing feel benefits from character-level merge semantics.
- **Which `wasmos:crdt` backend to pick as the collab default.** Loro has the richest sub-cap surface (map + array + text + counter + set + tree + movable-list). yrs is the most battle-tested. Automerge has strong offline-first ergonomics. rust-crdt is the composable primitive kit. Recommended: manifest defaults to Loro for Phase-B collab (widest sub-cap coverage for a Lexical-shaped tree editor); let per-doc `doc-config.provider-id` override for use cases that need Automerge's history story.

## Cross-links

- [vela-strategy.md §3](./vela-strategy.md#3-rewrite-famous-web-applications) — where Notion + CMS sit in the roadmap.
- [D-017 policy DSL](./decisions.md#d-017) — per-document permissions.
- [D-018 dataset](./decisions.md#d-018) — document persistence layer.
- [wasmos:blob-store WIT](../wit/deps/wasmos-blob-store/blob-store.wit) — image + attachment storage.
- [`~/git/wasmos-crdt`](../../wasmos-crdt/README.md) + [`wasmos-crdt.wit`](../../wasmos-crdt/wit/wasmos-crdt.wit) — the Phase-B collab-provider capability (provider-neutral: Loro / yrs / Automerge / rust-crdt).
- [`@vela/code-render`](../packages/code-render/) — code-block rendering (shipped 2026-08-09).
- [D-014 progressive reactivity](./decisions.md#d-014) — editor state as a reactive cell.
- [D-013 mount-time capabilities](./decisions.md#d-013) + revocation — edit-grant enforcement.
- [D-010 substrate](./decisions.md#d-010) — `wasmos:crdt`'s `export-state` composes with continuity for persistence.
- [D-008 SSR](./decisions.md#d-008) — server render of initial document.
