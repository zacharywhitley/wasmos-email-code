# Phase-3 rewrite plan — CMS (author + publish)

**Status:** planning, 2026-08-09
**Depends on:** [D-013](./decisions.md#d-013), [D-014](./decisions.md#d-014), [D-015](./decisions.md#d-015), [D-016](./decisions.md#d-016), [D-017](./decisions.md#d-017), [D-018](./decisions.md#d-018)
**Positions:** [vela-strategy.md §3 Example 5 CMS](./vela-strategy.md#example-5-cms--later-phase-3), the fifth Phase-3 rewrite and row A3 of [`docs/vela-rich-text-editor.md`](./vela-rich-text-editor.md).

## Preamble

A CMS-shaped rewrite is the fifth Phase-3 target because it is the
first Vela demo whose SURFACE is content authoring rather than
content viewing. Dashboard, kanban, chat, and github-viewer each
compose subscribed reads with (in three cases) a small mutation
per user gesture; every one of them treats the reactive substrate
as the mechanism for keeping N viewers legibly current over the
same shared row set. CMS is the first landing where a user sits in
the app for minutes at a time producing a document — heading,
paragraph, list, code, image — and the demo's job is to make that
composition survive a save, a refresh, and a publish.

CMS is also the first demo whose infrastructure story is a
composition of FOUR fresh landings shipped in the last two days:
row A1 (`wasmos:rich-text-doc` WIT + reference) and A2
([`@vela/rich-text`](../packages/rich-text/) — the Lexical wrapper
with the Vela block registry + doc-persistence adapter) both
shipped 2026-08-09; [`@wasmos/blob-store`](../packages/blob-store/)
shipped 2026-08-08; the D-018 write-side `wasmos:dataset` `apply`
verb shipped 2026-08-08. Every one of those landings had a demo of
its own (rich-text-demo, kanban / chat for dataset writes, github-
viewer for blob-store reads) — but CMS is the first landing that
composes them all in one shell. The image drag-drop path runs
through blob-store `put()`; the editor state persists through the
`bindToDocument(editor, doc, { debounceMs: 500 })` adapter over a
`createInMemoryDocumentStore()`; the article metadata (id, slug,
title, doc_id, author_id, status) lives in three `@wasmos/dataset`
tables; the "who may publish" gate authors in the D-017 policy DSL.

The strategy doc's [§3 preamble](./vela-strategy.md#3-rewrite-famous-web-applications)
frames the criterion: pick rewrites whose essence is what Vela is
for. A CMS's essence — a block-based authoring surface backed by a
persistent document, images uploaded to a byte store, article
metadata in relational tables, per-role publish gates, and a
read-only render for viewers — maps 1:1 onto the shipped
infrastructure with no new WIT interfaces and no new packages.
Nothing to ship infrastructure-wise; the demo composes what's
there.

## What a developer sees

Open the demo at `http://localhost:5319/`. The page mounts signed
in as `alice` (author role) by default. You'll see the standard
CMS chrome: a top-of-page article list split into two sections
(**Drafts** — visible to authors on their own drafts + admins, and
**Published** — visible to everyone), a "New article" button, and
per-article action links (Edit / Publish / View). Five flows
exercise the whole stack end-to-end:

- **(a) Log in as author → see own drafts + everyone's published.**
  Alice signs in via the top-of-page button (defaults to her). Her
  Drafts section shows the two drafts SHE authored; Bob's drafts
  are absent from her view (D-017 rule — draft visibility is
  author-scoped). The Published section shows the two published
  articles the seed ships with, regardless of authorship. Sign in
  as `carol` (reader role) via the same button — the Drafts
  section disappears entirely; only Published remains.

- **(b) New article → block-based editor with auto-save every
  500ms.** Click "New article". The router navigates to
  `/edit/:articleId` after minting a fresh `articles` row + a
  fresh `wasmos:rich-text-doc` document. The editor mounts on
  the returned document; Markdown shortcuts are wired (`#` for a
  heading, `- ` for a bullet list, `` ` `` for inline code, `>`
  for a quote, ` ``` ` to open a code fence). Every accepted
  Lexical update fans through the reactive `stateCell()` to the
  `bindToDocument` adapter, which coalesces bursts and writes a
  single `applyPatch` call after a 500 ms lull. The chrome shows
  a "Saved vN" indicator that ticks after each accepted write.

- **(c) Drag-drop image → uploaded to blob-store → embedded as
  image block referencing the blob key.** Drag an image file
  (`.png` / `.jpg` / `.webp`) onto the editor mount root. The
  drop handler reads the file's bytes, calls
  `blobStore.put({ key, bytes, contentType })` with a
  namespace-prefixed key (`articles/<article_id>/<uuid>.png`),
  and inserts a `ImageNode` referencing the returned key. The
  ambient `imageLoader` (wired at editor construction to
  `blobStore.get(key)`) hydrates the `<img src>` from the same
  namespace on the FIRST paint after mount and on every
  reload — the SerializedEditorState only carries the blob-store
  key, not the image bytes.

- **(d) Publish → article transitions draft → published; slug
  becomes readable URL `/articles/:slug`.** Click "Publish" in
  the editor chrome. The policy gate consults the JS-mirror of
  `cms.policy` for the `article.publish` rule (author OR admin);
  a denied publish fires a toast, a permitted publish issues a
  single `@wasmos/dataset` `update` on `articles` that flips
  `status` from `"draft"` to `"published"` and sets
  `published_at_ms`. The router navigates to the article's slug
  URL immediately after the write commits; the page renders as
  the read-only view (see (e)).

- **(e) Log in as viewer → article list shows only published;
  click through → renders read-only rich-text content.** Sign in
  as `carol` (reader role). The Drafts section disappears; only
  Published shows. Click the just-published article — the reader
  view opens at `/articles/:slug`, loads the document's
  `SerializedEditorState` via `documentStore.get(doc_id).load()`,
  deserializes into a read-only `@vela/rich-text` editor
  (`editor.setEditable(false)` at construction), and hydrates
  images through the same ambient `imageLoader` wired for the
  editor mode.

## Components

Enumerating what this composes. **Every dependency is already
shipped;** no infrastructure gaps.

- **`@vela/rich-text`** (shipped 2026-08-09) — the Lexical
  wrapper. `createEditor(rootEl, { imageLoader, codeBlockHighlighter,
  editable })` returns the `VelaEditor` handle; `bindToDocument(editor,
  doc, { debounceMs: 500 })` wires the auto-save + subscription
  adapter. The reader view sets `editable: false` at construction
  and skips `bindToDocument` — no writes, just a `deserialize(state)`
  after `document.load()`. First in-application composition of A2.
- **`@wasmos/rich-text-doc`** (shipped 2026-08-09) —
  `createInMemoryDocumentStore()` gives every article a persistent
  document with the WIT-shape optimistic-concurrency semantics.
  Rows in the `articles` dataset table reference a `doc_id` that
  keys into the document store. First in-application composition
  of A1.
- **`@wasmos/blob-store`** (shipped 2026-08-08) —
  `createInMemoryBlobStore()` seeded with a handful of hero
  images at boot. Drag-drop uploads go through the same
  interface. First in-application composition with rich-text
  (github-viewer was the first blob-store consumer overall).
- **`@wasmos/dataset`** — three `createMockDataset` handles behind
  a `resolve(table)` seam: `users`, `articles`, `categories`.
  `apply` is used for the `articles.status` flip on publish + for
  `articles.title` rename during editing (both via the D-018
  write-side `update` wrapper).
- **`@vela/reactive`** — `derive` for the drafts-visible filter
  cell; the reactive-cell subscription on `editor.stateCell()` is
  what `bindToDocument` internally wires. No cross-doc sync in
  this landing — single-tab is enough for the CMS story; a
  multi-tab collaborative Notion demo is B2's territory.
- **`@vela/auth-reactive`** — `principalCell` + role gate the
  Drafts section visibility and the New-article button. The same
  fake in-page runtime the sibling Phase-3 demos use.
- **`@vela/router`** — four route patterns:
  - `/` — article list (dual-section: Drafts + Published)
  - `/articles/:slug` — read view (public + own-drafts)
  - `/edit/:articleId` — editor view (author-only, policy-gated)
  - `/new` — new-article page (author-only)
- **`@vela/identity-local`** — dependency-only in this landing;
  the demo's fake in-page runtime matches the same shape the swap
  a real deployment would use.
- **`@wasmos/auth`** — the `Principal` shape the runtime consumes.
- **`crates/wasmos-policy`** — the DSL the read + edit + create +
  publish rules are authored in. The `.policy` file lives in the
  example tree; the JS-side runtime hard-codes the equivalent
  evaluation because there is no JS-side policy runtime yet (see
  Non-goals) — same pattern kanban + chat + github-viewer
  sanctioned.
- **`@vela/code-render`** (shipped 2026-08-09) — the editor's
  `codeBlockHighlighter` hook is wired to `highlight()` so
  ` ``` `-fenced code blocks in an article render with Shiki
  syntax highlighting. Same composition A2's rich-text-demo used.

## Data model

Three metadata tables live in the dataset, plus the document
store carries the rich-text state and the blob-store carries the
image bytes. Sketched as a DuckDB fixture:

```
users
  id                TEXT PRIMARY KEY
  display_name      TEXT
  role              TEXT   -- 'author' | 'reader' | 'admin'

articles
  id                TEXT PRIMARY KEY
  slug              TEXT   -- 'human-readable-url-slug'
  title             TEXT
  doc_id            TEXT   -- key into the wasmos:rich-text-doc store
  author_id         TEXT   -- FK → users.id
  status            TEXT   -- 'draft' | 'published'
  category_id       TEXT   -- FK → categories.id, nullable
  created_at_ms     TEMPORAL
  published_at_ms   TEMPORAL   -- 0 when status='draft'

categories
  id                TEXT PRIMARY KEY
  name              TEXT   -- 'engineering' | 'product' | 'general'
```

Seed rows: 3 users (`alice` + `bob` — both authors; `carol` —
reader), 5 articles (2 published + 3 drafts spread across the two
authors — one of the drafts has every block type demonstrated so
the seed exercises the whole registry), 3 categories
(`engineering`, `product`, `general`). The seed loader also
populates the document store with 5 canonical
`SerializedEditorState` documents (one per article) and the blob
store with 2-3 hero images referenced by the demonstration article.

The tables the demo mutates:

- `articles` — one `update` per publish (`SET status =
  'published', published_at_ms = ?, WHERE id = ?`); one `update`
  per title rename; one `insert` per "New article" click.

The document store mutates on every accepted editor state change
via `bindToDocument`'s debounced `applyPatch` call.

The blob store mutates on every image drag-drop via `put({
key: 'articles/<article_id>/<uuid>.<ext>', bytes, contentType })`.

## Policy

The `cms.policy` file (`examples/vela-cms/policy/cms.policy`)
authors the read + edit + create + publish rules. Full source:

```
policy "cms" version "0.1.0" {
    # Anyone can read a published article; the author can read
    # their own drafts; admins can read every draft.
    allow article.read(article)
        if action.target_status == "published"
        or action.target_author == principal.id
        or principal.role == "admin"

    # The author of an article can edit it; admins can edit any
    # article.
    allow article.edit(article)
        if action.target_author == principal.id
        or principal.role == "admin"

    # Only authors + admins can create new articles. Readers
    # cannot.
    allow article.create(article)
        if principal.role == "author" or principal.role == "admin"

    # Only the article's own author or an admin can publish it.
    allow article.publish(article)
        if action.target_author == principal.id
        or principal.role == "admin"
}
```

The runtime consults these rules client-side on every route
navigation + every editor / publish action. Because there is no
shipped JS-side policy runtime, the demo hard-codes the equivalent
evaluation in `src/main.mjs` with a comment pointing at the
`.policy` file as the source of truth we'd compile from once the
JS-side policy runtime lands. Same pattern kanban + chat +
github-viewer sanctioned.

## Success criteria

The Phase-3 CMS rewrite is done when four concrete assertions hold
end-to-end:

1. **Create + edit + save + publish round-trip persists.** Sign
   in as `alice`; click "New article"; the router navigates to
   `/edit/:articleId`; type a heading + a paragraph in the
   editor; wait 500 ms — the "Saved vN" indicator ticks past
   `v0`; click "Publish"; the router navigates to
   `/articles/:slug`; the article renders read-only with the
   entered content; a page reload lands on the same URL with the
   same content.

2. **Image drag-drop → blob-store → block render round-trip.**
   Drag a PNG onto the editor mount; the drop handler calls
   `blobStore.put(...)`; an `<img>` element appears in the
   editor referencing the blob-store key on its `data-blob-key`
   attribute (via the `ImageNode` decorator's `exportDOM`
   contract); after publish + navigation to the read view, the
   same `<img>` element renders with the same blob-store key.

3. **Draft is invisible to non-authors.** Sign in as `carol`
   (reader); navigate to `/`; the Drafts section is absent and
   the article list shows only the two published articles;
   navigating directly to `/edit/<some-draft-id>` renders a
   "You don't have access to edit this article" empty state.
   Sign in as `bob` (author, but not the author of alice's
   drafts); navigate to `/`; Bob's own drafts render but alice's
   drafts do not.

4. **Published article renders read-only for viewers.** Sign in
   as `carol` (reader); navigate to `/articles/<published-slug>`;
   the editor mounts with `editable=false`; typing into the
   rendered surface has no effect; the reactive `stateCell` does
   not fire; no `applyPatch` calls are issued against the
   document store.

## Non-goals

- **No real-time collaborative editing.** Two authors on the
  same document at the same time is the [B2 Notion landing](./vela-rich-text-editor.md)'s
  territory — it needs the CRDT-backed provider (row B1, shipped
  2026-08-09 at the Rust layer) with a browser-hosted transport,
  which is deferred. CMS Phase A is deliberately single-user;
  concurrent-edit conflicts are optimistic-last-writer-wins per
  the `bindToDocument` adapter's default.
- **No comments on articles.** Article-comment authoring needs
  the same rich-text surface this landing composes, but the
  policy shape + thread modeling is its own scope. A future
  landing layers a `article_comments` table + a comment-thread
  render on top with no new infrastructure.
- **No revision history.** The document store's optimistic-
  concurrency `version` column bumps on every accepted write, but
  the demo does not surface a version-picker UI or a diff-view
  between versions. Time-travel through document history is a
  future landing that composes the same store — the `apply-patch`
  audit trail is already the durable substrate.
- **No scheduled publish.** `published_at_ms` is set at
  publish-click time; there is no "publish at 9am tomorrow"
  affordance. A future landing composes a small scheduler +
  `articles.scheduled_at_ms` column with no new infrastructure.
- **No bulk export.** The editor's `serializeToMarkdown()` +
  `serializeToHtml()` helpers are available per-article for
  callers who want to export ONE article, but the demo does not
  ship a "download every published article as a zip" button.
  Trivial to layer as a follow-up; kept out of scope here.
- **No preview mode.** The demo publishes immediately on click;
  there is no "publish preview" state or an "unpublished changes"
  indicator distinguishing an edited-since-published draft from a
  never-published draft. A future landing composes both with a
  small state-machine column addition.
- **No new WIT interfaces.** Everything composes on shipped
  interfaces — `wasmos:dataset` (read + write), `wasmos:blob-store`,
  `wasmos:rich-text-doc`, `wasmos:auth/identity`,
  `wasmos:auth/authorization-provider`. Same discipline the prior
  Phase-3 landings committed to.
- **No new packages.** All under `examples/vela-cms/` plus this
  plan doc + a docs sweep. The strategy commits to demonstrating
  what the shipped surface can already do.
- **No JS-side policy runtime.** The `.policy` file lives in the
  example tree as the source of truth; the JS evaluation is
  hard-coded with a `TODO: swap for compiled record once the JS-
  side policy runtime lands` marker. Same rationale kanban +
  chat + github-viewer gave.

## Cross-links

- [vela-strategy.md §3 Example 5](./vela-strategy.md#example-5-cms--later-phase-3) —
  the sketch this plan makes concrete.
- [vela-strategy.md §3 preamble](./vela-strategy.md#3-rewrite-famous-web-applications) —
  the "choose rewrites whose essence is what Vela is for"
  rationale.
- [vela-rich-text-editor.md](./vela-rich-text-editor.md) — the
  infrastructure plan; this landing is row A3 (the CMS demo
  gating Phase A).
- [vela-phase-3-analytics-dashboard.md](./vela-phase-3-analytics-dashboard.md) —
  the first Phase-3 rewrite; this plan doc mirrors its shape.
- [vela-phase-3-kanban.md](./vela-phase-3-kanban.md) — the
  second Phase-3 rewrite; parallel plan doc.
- [vela-phase-3-chat.md](./vela-phase-3-chat.md) — the third
  Phase-3 rewrite; parallel plan doc.
- [vela-phase-3-github-viewer.md](./vela-phase-3-github-viewer.md) —
  the fourth Phase-3 rewrite; parallel plan doc.
- [`packages/rich-text/README.md`](../packages/rich-text/README.md) —
  the editor surface (`createEditor` + `bindToDocument` + block
  registry) this demo is the first in-application consumer of.
- [`packages/rich-text-doc/src/rich-text-doc.ts`](../packages/rich-text-doc/src/rich-text-doc.ts) —
  the JS-side mirror of the WIT `rich-text-doc` interface this
  demo persists article state through.
- [`packages/blob-store/src/blob-store.ts`](../packages/blob-store/src/blob-store.ts) —
  the byte store the drag-drop image uploads flow through.
- [`packages/dataset/README.md`](../packages/dataset/README.md) —
  the subscribe + query + apply surface every metadata table
  reads + writes flow through.
- [`packages/router/README.md`](../packages/router/README.md) —
  URL ↔ view mapping (four patterns in this demo).
- [D-017 policy DSL](./decisions.md#d-017) — the DSL the
  read + edit + create + publish rules are authored in.
- [D-018 D3 integration](./decisions.md#d-018) — the read-side +
  write-side dataset landings every metadata table flows through.
- [PLAN.md §14.13 @vela/rich-text](../PLAN.md#1413-velarich-text--lexical-wrapper--block-registry--shipped-2026-08-09) —
  the editor package this demo is the first in-application
  consumer of.
- [PLAN.md §14.9 wasmos:blob-store](../PLAN.md#149-wasmosblob-store-wit--in-memory-reference--shipped-2026-08-08) —
  the byte store this demo is the second in-application consumer
  of (github-viewer was first).
- [PLAN.md §14.12 wasmos:rich-text-doc](../PLAN.md#1412-wasmosrich-text-doc-wit--reference--shipped-2026-08-09) —
  the WIT + JS reference this demo persists article state
  through.
