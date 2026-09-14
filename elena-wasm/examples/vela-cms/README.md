# `@wasmos/example-vela-cms`

Phase-3 CMS end-to-end demo — the **fifth Phase-3 rewrite** per
[`docs/vela-phase-3-cms.md`](../../docs/vela-phase-3-cms.md), row
A3 of [`docs/vela-rich-text-editor.md`](../../docs/vela-rich-text-editor.md).
First landing that composes ALL FOUR of the recent authoring-
infrastructure landings in one shell: `@vela/rich-text` (A2, shipped
2026-08-09) + `@wasmos/rich-text-doc` (A1, shipped 2026-08-09) +
`@wasmos/blob-store` (shipped 2026-08-08) + the D-018 write-side
`@wasmos/dataset` `apply` verb (shipped 2026-08-08), on top of the
already-shipped `@vela/router` + auth-reactive + D-017 policy DSL
surface.

## What runs

- **Vite dev server on `:5319`.** No backend, no wasm, no real IdP.
- **Three fake users** — alice + bob (authors), carol (reader).
  Fake in-page `AuthRuntime` mirrors the `{ getPrincipal, subscribe }`
  shape `@vela/auth-reactive` accepts; a swap-in to
  `@vela/identity-local` + `@wasmos/auth` is a caller-side change.
- **Five seed articles** — two published, three drafts spread
  across the two authors. Seed rows under `seed/`:
  `users.json` (3), `articles.json` (5), `categories.json` (3),
  `documents.json` (5 canonical `SerializedEditorState` fixtures —
  `doc-002` demonstrates every block type in the registry),
  `blobs.json` (2 hero PNGs referenced by the demonstration
  article).
- **Mock `Dataset` provider** — three `createMockDataset` handles
  (`users`, `articles`, `categories`) behind a `resolve(table)`
  seam. `articles` is mutated on new-article + publish + title
  rename; the other two are read-only.
- **In-memory `RichTextDocStore`** — a fresh
  `createInMemoryDocumentStore()` seeded from `seed/documents.json`
  at boot. Each article's `doc_id` keys into it; edits persist
  through the `bindToDocument(editor, doc, { debounceMs: 500 })`
  adapter's debounced auto-save loop.
- **In-memory `BlobStore`** — a fresh `createInMemoryBlobStore()`
  seeded from `seed/blobs.json` at boot. Image drag-drop
  uploads add fresh entries via `put({ key, bytes, contentType })`
  under `articles/<article_id>/<uuid>.<ext>`.

## Run it

```sh
# From the repo root — build the peer packages first.
pnpm install
pnpm -F @wasmos/protocol build
pnpm -F @wasmos/dataset build
pnpm -F @wasmos/blob-store build
pnpm -F @wasmos/rich-text-doc build
pnpm -F @vela/reactive build
pnpm -F @vela/code-render build
pnpm -F @vela/rich-text build
pnpm -F @vela/router build
pnpm -F @vela/auth-reactive build
pnpm -F @wasmos/auth build
pnpm -F @vela/identity-local build

# Then boot the demo.
pnpm -F @wasmos/example-vela-cms dev
# → http://localhost:5319/
```

`pnpm start` and `pnpm dev` are aliases. `pnpm build` produces a
production bundle in `dist/`.

## What a developer sees

Open `http://localhost:5319/`. The page mounts signed in as
`alice` (author) by default. You'll see two sections in the
article list — **Drafts** (alice's own drafts + admin's-all view)
and **Published** (everyone can see). The "New article" button
appears above the sections for authors + admins.

Per the plan doc's [`§What a developer sees`](../../docs/vela-phase-3-cms.md#what-a-developer-sees),
five flows exercise the whole stack end-to-end:

### (a) Log in as author → see own drafts + everyone's published

The Drafts section shows alice's two drafts (`Notes on the CRDT
provider`, `Product notes Q3`). Bob's own draft (`Editor
scratchpad`) is absent from alice's view — the policy rule
`article.read` gates draft visibility on `action.target_author ==
principal.id`. Sign in as `bob` — his section now shows his own
draft and alice's are gone. Sign in as `carol` (reader) — the
Drafts section disappears entirely.

### (b) New article → block-based editor with auto-save every 500ms

Click "New article". A fresh `articles` row + a fresh
`wasmos:rich-text-doc` document are minted; the router navigates
to `/edit/:articleId`. The editor mounts with Markdown shortcuts
wired (`#` heading, `-` bullet, `` ` `` inline code, `>` quote,
` ``` ` code fence). Every accepted Lexical update fans through
the reactive `stateCell()` to the `bindToDocument` adapter, which
coalesces bursts and writes a single `applyPatch` call after a
500 ms lull. The "saved vN" indicator ticks after each accepted
write.

### (c) Drag-drop image → uploaded to blob-store → embedded as image block

Drag a `.png` / `.jpg` / `.webp` file onto the editor mount. The
drop handler:

```js
const buf = new Uint8Array(await file.arrayBuffer());
const key = `articles/${articleId}/${uuid}.${ext}`;
await blobStore.put({ key, contentType: file.type, bytes: buf });
editor.lexical.update(() => {
    const sel = $getSelection();
    const node = $createImageNode({ blobKey: key, alt: file.name });
    if ($isRangeSelection(sel)) sel.insertNodes([node]);
    else $getRoot().append(node);
}, { discrete: true });
```

The `SerializedEditorState` only carries the blob-store KEY, not
the image bytes — the ambient `imageLoader` wired at editor
construction hydrates the `<img src>` from the same blob-store on
first paint after mount and on every reload.

### (d) Publish → article transitions draft → published

Click "Publish" in the editor toolbar. The JS mirror of
`article.publish` consults role + author; a denied publish surfaces
a toast. A permitted publish flushes pending edits, then fires:

```js
await provider.get("articles").apply({
    table: "articles",
    op: {
        tag: "update",
        val: {
            set: [
                { name: "status", value: { tag: "string-value", val: "published" } },
                { name: "published_at_ms", value: { tag: "temporal-value", val: BigInt(nowMs) } },
            ],
            where: { sql: `id = '${articleId}'`, parameters: { tag: "positional", val: [] } },
        },
    },
});
```

The router navigates to `/articles/:slug` immediately after the
write commits.

### (e) Log in as viewer → published-only list → read-only render

Sign in as `carol` (reader). The article list shows only the
Published section. Click the just-published article — the reader
view opens at `/articles/:slug`, loads the document's
`SerializedEditorState` via `documentStore.get(doc_id).load()`,
deserializes into a read-only `@vela/rich-text` editor
(`editor.setEditable(false)` at construction), and hydrates images
through the same ambient `imageLoader` wired for the editor mode.
Typing into the read surface has no effect; no `applyPatch` calls
are issued.

The rule lives at [`policy/cms.policy`](./policy/cms.policy):

```
allow article.read(article)
    if action.target_status == "published"
    or action.target_author == principal.id
    or principal.role == "admin"
```

Because there's no shipped JS-side policy runtime yet, the JS-side
checks in `src/main.mjs` (`evaluateArticleRead`,
`evaluateArticleEdit`, `evaluateArticleCreate`,
`evaluateArticlePublish`) hard-code the same predicates with a
`TODO` marker pointing at the `.policy` file. Same pattern kanban +
chat + github-viewer sanction. When a `@vela/policy` compiled-record
consumer lands, the JS functions become two-line calls into it and
the `.policy` file becomes the sole authoring surface.

## Notifications

The header carries a **Notifications** bell (`data-testid=notif-bell`)
with an unread count badge. When an article transitions from **draft
→ published** (the Publish button in the edit view), the demo posts a
broadcast notification through `@wasmos/notifications`:

```js
notifications.post({
    severity: "info",
    title: `New article: ${article.title}`,
    body: `${authorLabel} published "${article.title}".`,
    source: "cms",
    targetPrincipal: undefined,  // broadcast to all readers
    actionUrl: `/articles/${article.slug}`,
});
```

- **Broadcast (`targetPrincipal: undefined`)** so every signed-in
  reader — regardless of role — sees the announcement in their
  bell dropdown.
- **Republish (already-published article)** does NOT re-post; the
  notification fires only on the draft→published transition so
  readers aren't spammed on subsequent edits.
- **Cross-tab.** The store is constructed with
  `{ enableCrossTab: true, channelName: "wasmos-vela-cms-notifications" }`
  so a publish in tab A appears in tab B's bell without a page
  refresh via `BroadcastChannel`.
- **Header badge** consumes `unreadCountCell(store, principal.id)`
  from `@wasmos/notifications/reactive-adapter`. Clicking the
  bell opens a dropdown listing the 20 most-recent notifications
  and calls `markAllRead` so the count resets.

The store is in-memory (no persistence across refresh); a
persistence-backed provider is a follow-up.

## Bundle size

Vite production build (`pnpm build`) — measured 2026-08-09 after
the `@vela/code-render` fine-grained-bundle landing.

| Asset | Size (raw) | Size (gzipped) |
|-------|------------|----------------|
| `dist/assets/index-*.js` (main entry) | 425 KB | **133 KB** |
| `dist/index.html` (shell + inline CSS) | 10 KB | ~2.4 KB |
| `dist/assets/wasm-*.js` (Oniguruma WASM — lazy) | 622 KB | 231 KB |
| Per-language Shiki grammars (lazy) | 60-800 KB each | 5-30 KB each |
| Per-theme Shiki themes (lazy) | 10-15 KB each | 2-3 KB each |

**Bundle budget: ≤180 KB gzipped** (plan-doc constraint). Actual
measured: **133 KB gzipped** for the main entry chunk — under budget
by ~47 KB. (+2.4 KB gzipped over the pre-notifications-wiring
baseline of 130 KB; that covers `@wasmos/notifications` +
`@wasmos/notifications/reactive-adapter` + the header bell chrome.) The main chunk carries the Lexical core + every Lexical
plugin (`@lexical/rich-text` / `@lexical/list` / `@lexical/code` /
`@lexical/markdown` / `@lexical/utils`) + the Vela block registry +
the CMS shell + Shiki's core (`shiki/core` + `bundledLanguages` +
`bundledThemes` stubs) + demo-data + policy mirrors + auth adapter
+ router. Per-language Shiki grammar chunks (typescript / rust /
etc.), theme chunks, AND the Oniguruma WASM binary lazy-load on
first code-block render — no shell budget for grammars, themes,
or the regex engine's binary.

The rich-text editor is by far the heaviest single dependency;
kanban / chat / github-viewer's shells all sit under 100 KB
gzipped because they don't compose Lexical. CMS's ratio matches
what the A2 landing measured for `examples/vela-rich-text-demo/`
(122 KB gzipped for a bare editor + code-render core + one
document). The +8 KB delta covers the article-list + read-view +
edit-view scaffolding, the three-table dataset provider, the
policy mirror functions, and the drag-drop upload handler.

## Non-goals for this landing

Per the plan doc's [`§Non-goals`](../../docs/vela-phase-3-cms.md#non-goals),
none of the following ship here:

- Real-time collaborative editing (row B2 Notion demo territory —
  needs the row B1 CRDT-backed provider with a browser transport).
- Article comments (needs the same rich-text surface + its own
  policy shape).
- Revision history / time-travel UI.
- Scheduled publish.
- Bulk export (per-article `serializeToMarkdown()` +
  `serializeToHtml()` helpers are available; no zip-download UI).
- Preview mode.
- A JS-side policy runtime.

## Deferred / follow-ups tracked against this demo

### JS-side policy runtime

Same story as kanban + chat + github-viewer. The `.policy` file
is the source of truth; the JS checks in `evaluateArticleRead` +
`evaluateArticleEdit` + `evaluateArticleCreate` +
`evaluateArticlePublish` are hand-authored mirrors. A `@vela/policy`
package that compiles the DSL to a JS-side authorization-record
consumer would replace the hand-authored checks with a
`policy.check("article.publish", { target_author, target_status },
principal)` call.

### Real dataset + document-store + blob-store providers

The demo ships in-memory mock providers for all three. A
production deployment would swap:

- `@wasmos/dataset`'s mock provider for a `duckdb-wasm` /
  IndexedDB-backed provider satisfying the same `Dataset`
  interface with zero runtime change.
- `@wasmos/rich-text-doc`'s in-memory reference for the
  dataset-backed reference (`crates/wasmos-rich-text-doc`) or
  the CRDT-backed provider (`crates/wasmos-rich-text-doc-crdt`)
  behind a browser transport.
- `@wasmos/blob-store`'s in-memory reference for a filesystem-
  backed / S3-shaped provider (each landing its own follow-up
  crate), optionally wrapped in a policy-gating provider
  integrated with D-016 / D-017 for per-blob authorization.

All three swaps are caller-side changes; the demo's render logic
never touches the concrete provider implementation.

### `@vela/identity-local` swap-in

Same shape as the other Phase-3 demos. Fake in-page runtime today;
a real deployment stands up the axum backend and calls
`createLocalProvider()` + `installAuth`.

### Article comments

Once the rich-text editor is composed (this landing), an
`article_comments` table + a comment-thread render + a
comment-authoring surface (reusing the same editor with
`namespace: "vela-cms-comment"`) layer on top with no new
infrastructure.

### Revision-history UI

The document store's optimistic-concurrency `version` column
already tracks every accepted write; a "version picker" chrome +
a diff-view between two versions layer on top with no new
infrastructure — the durable audit trail is already the substrate.

## Playwright

`tests/browser/vela-cms.spec.ts` — one spec walking the golden
path (mount as alice → new-article → editor mounts → insert
heading + paragraph → auto-save fires → seed image → block
appears → publish → article visible at `/articles/:slug` → log in
as carol → article list shows only published → click through →
renders read-only).

Runs via the standard browser matrix:

```sh
# From tests/browser/
TEST_SPECS=vela-cms pnpm exec playwright test --project=chromium
```

Local `pnpm exec playwright test` OOMs match the D-019 JSPI
landing and the sibling Phase-3 demos' shape (`exit 137` on the
same test agent). Direct `chromium.launch()` probing bypasses the
runner and confirms every flow works.

## File tour

```
examples/vela-cms/
├── README.md                       ← you are here
├── package.json
├── vite.config.mjs
├── index.html                      ← auth chrome + #main pane + CSS
├── policy/
│   └── cms.policy                  ← read + edit + create + publish rules
├── seed/
│   ├── users.json                  ← 3 rows (alice, bob authors; carol reader)
│   ├── articles.json               ← 5 rows (2 published + 3 drafts)
│   ├── categories.json             ← 3 rows
│   ├── documents.json              ← 5 SerializedEditorState fixtures
│   └── blobs.json                  ← 2 hero PNGs
└── src/
    ├── main.mjs                    ← boot: subscribe, route, render 4 views
    └── demo-data.mjs               ← 3 mock datasets + doc-store + blob-store seeders
```

## Cross-links

- [Phase-3 CMS plan](../../docs/vela-phase-3-cms.md) — the
  full landing plan + success criteria.
- [Rich-text editor plan](../../docs/vela-rich-text-editor.md) —
  this landing is row A3, the demo gating Phase A.
- [Phase-3 github-viewer plan](../../docs/vela-phase-3-github-viewer.md) —
  the sibling this demo's shape mirrors.
- [`@vela/rich-text` README](../../packages/rich-text/README.md) —
  the editor surface (`createEditor` + `bindToDocument` + block
  registry) this demo is the first in-application consumer of.
- [`@wasmos/rich-text-doc` runtime](../../packages/rich-text-doc/src/rich-text-doc.ts) —
  the JS-side mirror of the WIT `rich-text-doc` interface this
  demo persists article state through.
- [`@wasmos/blob-store` runtime](../../packages/blob-store/src/blob-store.ts) —
  the byte store the drag-drop image uploads flow through.
- [D-017 policy DSL](../../docs/decisions.md#d-017) — the DSL
  the `.policy` file is authored in.
- [D-018 D3 integration](../../docs/decisions.md#d-018) — the
  dataset landing every metadata table subscription + write
  flows through.
