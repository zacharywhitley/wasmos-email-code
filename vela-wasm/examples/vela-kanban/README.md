# `@wasmos/example-vela-kanban`

Phase-3 kanban end-to-end demo — the **second Phase-3 rewrite** per
[`docs/vela-phase-3-kanban.md`](../../docs/vela-phase-3-kanban.md).
Small polished proof that the write-side dataset landing (2026-08-08),
`@vela/router`, `@vela/reactive`'s cross-doc transport, the auth-
reactive principal + role cells, and the policy DSL compose into a
real drag-drop application with per-column permissions.

## What runs

- **Vite dev server on `:5314`.** No backend, no wasm, no real IdP.
- **One board, four columns, ~12 cards, three fake users.** Seed
  rows live under `seed/` as plain JSON — `boards.json` (1),
  `columns.json` (4), `cards.json` (12), `users.json` (3).
- **Mock `Dataset` provider** — four `createMockDataset` handles
  wrapped by a small BroadcastChannel fan-out (`src/demo-data.mjs`
  `createKanbanProvider`). Every mutation flowing through
  `dataset.apply` gets tagged with an origin id and shipped to the
  `wasmos-kanban-sync` channel; peer tabs replay the same
  `ApplySpec` locally. Reads never broadcast.
- **In-page fake `AuthRuntime`** — three hardcoded users satisfying
  the same `{ getPrincipal, subscribe }` shape `@vela/auth-reactive`
  accepts. `alice` and `bob` are members; `carol` is admin.

## Run it

```sh
# From the repo root — build the peer packages first.
pnpm install
pnpm -F @wasmos/protocol build
pnpm -F @wasmos/dataset build
pnpm -F @vela/reactive build
pnpm -F @vela/router build
pnpm -F @vela/auth-reactive build
pnpm -F @wasmos/auth build
pnpm -F @vela/identity-local build

# Then boot the demo.
pnpm -F @wasmos/example-vela-kanban dev
# → http://localhost:5314/
```

`pnpm start` and `pnpm dev` are aliases. `pnpm build` produces a
production bundle in `dist/`.

## What a developer sees

Open `http://localhost:5314/`. The page mounts signed in as `alice`
(member) by default. You'll see the **Engineering Q3** board with
four columns and ~12 cards.

Per the plan doc's [`§What a developer sees`](../../docs/vela-phase-3-kanban.md#what-a-developer-sees),
four flows exercise the whole stack end-to-end:

### (a) Drag a card between columns

Grab any card in **Backlog** with the mouse and drop it on **In
Progress**. The card jumps to the new column; a subsequent reload
lands it in In Progress. Under the hood the drop dispatched:

```js
provider.get("cards").apply({
    table: "cards",
    op: { tag: "update", val: {
        set: [
            { name: "column_id", value: { tag: "string-value", val: "in-progress" } },
            { name: "position",  value: { tag: "number-value", val: <next> } },
            { name: "updated_by", value: { tag: "string-value", val: "alice" } },
            { name: "updated_at", value: { tag: "temporal-value", val: <now-ms> } },
        ],
        where: { sql: "id = '<cardId>'", parameters: { tag: "positional", val: [] } },
    }},
});
```

The board subscribes to the `cards` table via `dataset.subscribe`;
the resulting delta re-renders exactly the affected card. No manual
DOM patching, no bespoke redraw path.

### (b) Log in as admin vs member and see column-drop permissions change

Boot default (alice / member). Drop a card into **In Review** — the
card snaps back and a toast appears:

> You need admin permission to move cards into In Review

Now click **"Sign in as carol (admin)"** at the top of the page.
Repeat the same drop. It succeeds. Same drag, different principal,
different outcome.

The rule lives at [`policy/kanban.policy`](./policy/kanban.policy):

```
allow card.move(card)
    if action.target_column != "in-review"
    or principal.role == "admin"
```

Because there's no shipped JS-side policy runtime yet, the JS-side
check in `src/main.mjs` `evaluateCardMove` hard-codes the same
predicate with a `TODO` marker pointing at the `.policy` file. When
a `@vela/policy` compiled-record consumer lands, the JS function
becomes a two-line call into it and the `.policy` file becomes the
sole authoring surface. Kept documented so a reviewer diffs the JS
against the file.

### (c) Open a second tab, move a card, watch it move in the first tab live

Open `http://localhost:5314/` in a second tab (Cmd+T, paste). Move a
card in either tab. The other tab reflects the move within one paint
frame — no reload, no refresh button.

The transport is `BroadcastChannel("wasmos-kanban-sync")`. The
sender fans an `{ kind: "apply", originId, spec }` message; peer
tabs' providers see the message and replay the `ApplySpec` locally,
which produces a local delta that flows to the subscribe callback
the same way as a local mutation would. The `originId` filter drops
the sender's own echo so the mutation doesn't ping-pong.

`@vela/reactive/cross-doc` is the shape this pattern follows;
kanban uses a direct BroadcastChannel wrapper because the wire unit
is an `ApplySpec`, not a cell value. Same idea, same anti-loop
guards.

### (d) Share a board URL, land back at the same view

Copy the URL. Paste into a new tab. The router matches
`/boards/:boardId`, extracts `engineering-q3`, and renders the same
board. Because this landing ships one board, sharing is trivial —
the value here is that the same seam extends to N boards without
changing the runtime.

## Notifications

The header carries a **Notifications** bell (`data-testid=notif-bell`)
with an unread count badge. On every successful card move, the card's
`assigned_to` receives a directed notification through
`@wasmos/notifications`:

```js
notifications.post({
    severity: "info",
    title: `Card moved: ${card.title}`,
    body: `${card.title} moved from ${srcColumn.title} to ${dstColumn.title} by ${principal.display_name}`,
    source: "kanban",
    targetPrincipal: card.assigned_to,
    actionUrl: `/boards/${boardId}?card=${card.id}`,
});
```

- **Self-move filtered.** Alice moving her own card does NOT ping
  herself.
- **Unassigned card.** A move with no `assigned_to` posts no
  notification.
- **Cross-tab.** The store is constructed with
  `{ enableCrossTab: true, channelName: "wasmos-vela-kanban-notifications" }`
  so a move in tab A (alice) appears in tab B's bell (bob, same
  origin, bob is the card's assignee) without a page refresh.
- **Header badge** consumes `unreadCountCell(store, principal.id)`
  from `@wasmos/notifications/reactive-adapter`. Clicking the
  bell opens a dropdown listing recent card-moved pings and
  calls `markAllRead` so the count resets.

The store is in-memory (no persistence across refresh); a
persistence-backed provider is a follow-up.

## Bundle size

Vite production build (`pnpm build`):

| Asset | Raw | Gzipped |
|-------|-----|---------|
| `dist/index.html` | ~12.0 KB | ~2.5 KB |
| `dist/assets/index-*.js` (whole app) | ~35.6 KB | ~11.6 KB |

Under any reasonable budget for a single-board demo. Baseline (pre-
notifications) was ~10 KB gzipped; +2.7 KB gzipped covers
`@wasmos/notifications` + reactive-adapter + `@vela/reactive/graph`
sub-entry + the header bell chrome. Adding a second board or a
card-detail modal grows the app JS by a couple KB; the runtime deps
(`@wasmos/dataset`, `@vela/router`, `@wasmos/notifications`) are
the dominant per-app fixed cost.

## Non-goals for this landing

Per the plan doc's [`§Non-goals`](../../docs/vela-phase-3-kanban.md#non-goals),
none of the following ship here:

- Real-time WebSocket push (BroadcastChannel is enough).
- Card comments, card attachments (blob-store WIT not shipped).
- Multi-board navigation (one board, `engineering-q3`).
- A drag-drop library (HTML5 draggable is enough).
- A JS-side policy runtime (compiled from the `.policy` file — TODO).

## Deferred / follow-ups tracked against this demo

### JS-side policy runtime

The `.policy` file is the source of truth; the JS check in
`evaluateCardMove` is a hand-authored mirror. A `@vela/policy`
package that compiles the DSL to a JS-side authorization-record
consumer would replace the hand-authored check with a `policy.check(
"card.move", { target_column }, principal)` call. Kept documented
so the swap is a mechanical edit.

### Real dataset provider

The demo ships a mock provider running four `createMockDataset`
handles over hand-authored seed rows. A `duckdb-wasm` provider
satisfies the same `Dataset` interface with zero runtime change;
same story as the dashboard demo.

### `@vela/identity-local` swap-in

Same shape as the dashboard demo. The fake in-page `AuthRuntime`
matches `principalCell`'s `{ getPrincipal, subscribe }` contract;
swapping requires adding `@vela/identity-local` at the callsite +
running the axum backend.

### Persistence across reloads

The mock provider is in-memory. Reloading either tab starts fresh
from the seed. A real deployment (IndexedDB / Zenoh-backed dataset)
would persist across reloads without any renderer-side change.

## Playwright

`tests/browser/vela-kanban.spec.ts` — one spec walking the golden
path (mount → drop a card in In Progress → try to drop into In
Review as member → toast fires → sign in as admin → same drop
succeeds → second page context reflects the move). Chromium-first
per the D-012 cadence; firefox + webkit registered as follow-ups.

Runs via the standard browser matrix:

```sh
# From tests/browser/
TEST_SPECS=vela-kanban pnpm exec playwright test --project=chromium
```

Local `pnpm exec playwright test` OOMs match the D-019 JSPI landing
and the vela-dashboard landing shape (`exit 137` on the same test
agent). Direct `chromium.launch()` probing bypasses the runner and
confirms every flow works.

## File tour

```
examples/vela-kanban/
├── README.md                    ← you are here
├── package.json
├── vite.config.mjs
├── index.html                   ← auth chrome + #board + #toast
├── policy/
│   └── kanban.policy            ← per-column drop rule (source of truth)
├── seed/
│   ├── boards.json              ← 1 row
│   ├── columns.json             ← 4 rows
│   ├── cards.json               ← 12 rows
│   └── users.json               ← 3 rows
└── src/
    ├── main.mjs                 ← boot: mount, subscribe, drag-drop, policy gate
    └── demo-data.mjs            ← the provider — 4 mock datasets + BroadcastChannel fan-out
```

## Cross-links

- [Phase-3 kanban plan](../../docs/vela-phase-3-kanban.md) — full
  landing plan + success criteria.
- [Phase-3 dashboard plan](../../docs/vela-phase-3-analytics-dashboard.md) —
  the first Phase-3 rewrite, shape this demo matches.
- [`@wasmos/dataset` write-side landing](../../docs/decisions.md#d-018) —
  the mutation surface this demo is the first-in-practice consumer of.
- [D-014 progressive reactivity](../../docs/decisions.md#d-014) —
  cross-doc cell sync (the reactive substrate whose transport pattern
  this demo mirrors).
- [D-017 policy DSL](../../docs/decisions.md#d-017) — the DSL the
  `.policy` file is authored in.
- [`packages/router/README.md`](../../packages/router/README.md) — URL
  ↔ view mapping.
