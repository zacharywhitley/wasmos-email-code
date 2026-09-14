# vela-notion — collaborative editor demo

Sixth Phase-3 rewrite. Row B2 of the [rich-text editor plan](../../docs/vela-rich-text-editor.md); full plan lives at [`docs/vela-phase-3-notion.md`](../../docs/vela-phase-3-notion.md).

Puts A2 (editor) and B1 (CRDT-backed provider) together for real-time collaborative editing. First Vela demo that runs **genuine CRDT semantics in the browser** — via [`loro-crdt`](https://www.npmjs.com/package/loro-crdt), the JS wasm binding of the same Loro library the `wasmos-crdt` Rust registry's default provider wraps.

## Run it

```sh
pnpm -F @wasmos/example-vela-notion dev
```

Serves on `:5320`. The auth badge in the top strip starts as `alice · writer`; three login buttons flip the fake principal.

## Two-tab collab test — the demo's headline flow

Open two browser tabs at `http://127.0.0.1:5320/` side by side. In each tab:

1. Sign in as a different user (tab 1 as alice, tab 2 as bob).
2. Click `Q3 Planning Notes` in the sidebar. Both tabs open the same page.
3. Type in tab 1. Watch tab 2's editor render the same content within a paint frame.
4. Type in tab 2. Watch tab 1 pick it up.
5. Type in BOTH tabs at the same time; the CRDT merges the concurrent edits deterministically — both tabs settle on the same final state.

Presence sidebar shows each peer's colored dot + display name. The current tab's peer is not filtered (both dots appear); a production surface would filter self.

## Policy-gated edit — the deny path

Sign in as alice and click `On-call runbook (admin-only)` in the sidebar. The right pane shows the page title but the editor is **read-only** — toolbar hidden, contenteditable off, a yellow banner reads "This page is read-only for you." Sign out and sign in as carol (admin); the editor is now editable.

## Composition

- **`@vela/rich-text`** (A2) — the block editor.
- **`@wasmos/rich-text-doc-loro`** (**new**) — browser-side Loro-backed provider of `wasmos:rich-text-doc`. Real CRDT semantics; cross-tab peer transport via BroadcastChannel.
- **`@vela/router`** — `/page/:id` routes; refresh preserves the current page selection.
- **`@vela/reactive`** — the presence sidebar derives from the store's presence mirror.
- **fake `AuthRuntime`** — same shape [`vela-chat`](../vela-chat/) + [`vela-github-viewer`](../vela-github-viewer/) use.
- **policy JS mirror** — matches [`policy/notion.policy`](./policy/notion.policy) (source of truth). Replaced by a `@vela/policy` compiled-record consumer when the JS-side runtime lands.

## Cross-node collab is future work

BroadcastChannel is same-origin only. Real cross-machine collab requires a transport for `wasmos:crdt` (WebRTC / WebTransport per D-010). The `createLoroCrdtDocumentStore({ channel })` seam already accepts a `BroadcastChannel`-shaped bridge (`postMessage` / `onmessage` / `close`), so wiring a real overlay is a plumb-in rather than a rewrite. Tracking issue: [D-010 substrate landing](../../docs/decisions.md#d-010).

## Non-goals in this landing

- No offline / reconnect handling (Phase C).
- No cross-node peer sync (see above).
- No version history / time-travel (Loro maintains an oplog; a follow-up would surface `doc.checkout(frontiers)` under a history pane).
- No comments / suggestions / threaded replies.
- No editor-cursor presence (a follow-up wires `LoroEphemeralStore` for per-peer caret + selection markers).

## Test-hooks

`window.__velaNotion` exposes a small surface a Playwright spec drives:

- `loginAs(userId)` / `logout()`
- `getEditor()` / `getBinding()` / `getStore()`
- `setEditorText(text)` — replaces the editor state with a single paragraph carrying `text`; flushes the debounced write.
- `getEditorText()` — extracts the current text content of the editor's paragraphs.
- `flushWrite()` — force-flush the pending debounced write.
- `getPresence()` — snapshot the current presence entries.
- `getCurrentPageId()` / `getCurrentDocId()` / `getSeed()`

See [`../../tests/browser/vela-notion.spec.ts`](../../tests/browser/vela-notion.spec.ts) for the shipping spec.

## Bundle size

Vite production build (`pnpm build`) — measured 2026-08-09.

| Asset | Size (raw) | Size (gzipped) |
|-------|------------|----------------|
| `dist/assets/index-*.js` (main entry) | 344 KB | **94 KB** |
| `dist/assets/loro_wasm_bg-*.wasm` (Loro CRDT WASM) | 3.17 MB | 1.05 MB |

Notion doesn't render code blocks in its default surface, so it
doesn't pull `@vela/code-render` into the graph — the shell is
Lexical + rich-text + the Loro-provider bridge, all under the
100 KB gzip budget the plan doc sets. Loro's WASM binary is a
lazy chunk fetched on first document open. Unchanged by the
`@vela/code-render` fine-grained-bundle landing (2026-08-09).
