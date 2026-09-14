# Phase-3 rewrite plan — kanban board

**Status:** planning, 2026-08-08
**Depends on:** [D-013](./decisions.md#d-013), [D-014](./decisions.md#d-014), [D-015](./decisions.md#d-015), [D-016](./decisions.md#d-016), [D-017](./decisions.md#d-017), [D-018](./decisions.md#d-018)
**Positions:** [vela-strategy.md §3 Example 2](./vela-strategy.md#example-2-kanban-board-trello-shaped--second-rewrite), the second Phase-3 rewrite

## Preamble

A Trello-shaped kanban board is the second Phase-3 rewrite because
every subsystem the analytics dashboard exercised on the READ side
also has to compose end-to-end on the WRITE side. Dragging a card
between columns is a mutation that persists, propagates to every open
viewer, and passes (or fails) a policy check — all three legs of the
Vela story in one legibly-reactive interaction.

Kanban stays smaller than dashboard by design. One board, four
columns, ~12 cards, three fake users. The whole demo fits on one
screen. It's the "small polished proof" while the dashboard is the
"everything at once" story: less surface area, still exercises the
write-side dataset, the cross-tab reactive glue, the policy DSL's
per-column rules, and the auth-reactive principal + role cells that
gate the interaction.

The strategy doc's [§3 preamble](./vela-strategy.md#3-rewrite-famous-web-applications)
frames the criterion: pick rewrites whose essence is what Vela is for.
Kanban's essence — mutable shared state, per-role permissions,
optimistic-on-a-drop reactivity — maps 1:1 onto the infrastructure
that shipped through Phase 2 (`@vela/reactive` cross-doc) and the
2026-08-08 write-side dataset landing. Nothing new to ship
infrastructure-wise; the demo composes what's there.

## What a developer sees

Open the demo at `http://localhost:5314/`. The page mounts signed in
as `alice` (member role) by default. You'll see one board titled
**Engineering Q3** with four columns — Backlog, In Progress, In
Review, Shipped — and ~12 cards distributed across them. Four flows
exercise the whole stack end-to-end:

- **(a) Drag a card between columns.** Grab any card in Backlog with
  the mouse, drop it on In Progress. The card moves and stays put
  after refresh — the drop dispatched an `@wasmos/dataset` `update`
  that mutated the cards table; the board is subscribed to that
  table via `dataset.subscribe`, so the delta re-renders the board
  as soon as the write commits.

- **(b) Log in as admin vs member.** Alice (member) can drop cards
  into Backlog, In Progress, or Shipped freely, but attempting to
  drop a card into **In Review** bounces the card back to its
  origin column and surfaces a toast: "You need admin permission
  to move cards into In Review." Sign in as `carol` (admin) via
  the top-of-page button and the same drop succeeds — same drag,
  different principal, different outcome. The rule is one line in
  `examples/vela-kanban/policy/kanban.policy`; the JS-side
  authorization check reads verbatim from that source of truth.

- **(c) Open a second tab, move a card, watch it move in the first
  tab live.** The dataset provider wraps every successful mutation
  in a `BroadcastChannel.postMessage` on a channel named
  `wasmos-kanban-sync`; the other tab's provider subscribes and
  re-applies the mutation locally. `@vela/reactive/cross-doc` is
  the exact seam this uses — no WebSocket, no server, same-origin
  BroadcastChannel handles the demo.

- **(d) Share a board URL, land back at the same view.**
  `@vela/router` matches `/boards/engineering-q3` (the demo's
  single-board pattern) and re-renders on navigation. A refresh
  or a paste-into-a-new-tab lands on the same board because the
  URL — not client state — is authoritative.

## Components

Enumerating what this composes. **Every dependency is already
shipped;** no infrastructure gaps.

- **`@wasmos/dataset`** — `apply` verb with `insert` / `upsert` /
  `update` / `deleteRows` wrappers (shipped 2026-08-08 per D-018
  Phase-3 write-side). The mock provider's write path fans deltas
  through the same subscription channel a read-side subscribe uses,
  which is the invariant the demo depends on for cross-tab sync.
- **`@vela/reactive`** — `derive`, `effect`, and `syncAcrossDocuments`
  from `cross-doc.ts` (D-014, shipped Phase-2). BroadcastChannel
  transport is the demo path; the fallback `localStorage` transport
  works for older browsers.
- **`@vela/auth-reactive`** — the `AuthRuntime` interface the demo's
  fake in-page auth adapter satisfies (three hardcoded users). Same
  interface `@vela/identity-local` satisfies for a real backend.
- **`@vela/router`** — URL ↔ board mapping. One pattern
  (`/boards/:boardId`), no guards this landing (the policy DSL owns
  the per-column authorization; the router doesn't need to).
- **`@vela/identity-local`** — dependency-only in this landing. The
  demo's fake in-page runtime matches the same `{ getPrincipal,
  subscribe }` shape `principalCell` accepts; a swap to
  `createLocalProvider()` requires an axum backend and is a
  caller-side change, exactly like the dashboard demo's swap-in
  note.
- **`@wasmos/auth`** — the `Principal` shape the runtime consumes.
- **`crates/wasmos-policy` + `crates/wasmos-policy-lsp`** — the DSL
  the per-column rule is authored in (D-017 Phases 1-5, shipped
  2026-08-07/08). The source-of-truth `.policy` file lives in the
  example's tree; the JS-side runtime hard-codes the equivalent
  evaluation because there is no JS-side policy runtime yet (see
  Non-goals).

## Data model

Kanban runs a mock provider (option (b) per the dashboard plan's
"Data model" section — a JS-executed provider over hand-authored seed
rows) that satisfies the same `Dataset` shape the DuckDB reference
implements. Four tables live in the seed:

```
boards
  id            TEXT PRIMARY KEY
  title         TEXT

columns
  id            TEXT PRIMARY KEY
  board_id      TEXT
  title         TEXT
  position      INTEGER

cards
  id            TEXT PRIMARY KEY
  column_id     TEXT
  title         TEXT
  description   TEXT
  position      INTEGER
  assigned_to   TEXT
  updated_at    TEMPORAL
  updated_by    TEXT

users
  id            TEXT PRIMARY KEY
  display_name  TEXT
  role          TEXT   -- 'member' or 'admin'
```

Seed rows: 1 board (`engineering-q3`, "Engineering Q3"), 4 columns
(`backlog` / `in-progress` / `in-review` / `shipped` with positions
0..3), ~12 cards spread across the columns, 3 users (`alice` +
`bob` as members, `carol` as admin).

The only table the demo mutates is `cards`. `update` per drop —
`SET column_id = ?, position = ?, updated_by = ?, updated_at = ?
WHERE id = ?` — bound through `@wasmos/dataset`'s ergonomic
`update(dataset, "cards", set, where)` wrapper.

## Policy

The per-column rule that makes kanban a good D-017 use case. Full
source lives at `examples/vela-kanban/policy/kanban.policy`:

```
policy "kanban" version "0.1.0" {
    # Everyone with a role can read cards.
    allow card.read(card) if principal.role != ""

    # Members and admins can create new cards.
    allow card.create(card)
        if principal.role == "member" or principal.role == "admin"

    # The interesting rule: any column EXCEPT "in-review" is
    # anyone-may-drop. In Review is admin-only.
    allow card.move(card)
        if action.target_column != "in-review"
        or principal.role == "admin"

    # Only admins can delete cards.
    allow card.delete(card) if principal.role == "admin"
}
```

The runtime consults this rule client-side on every drop. Because
there is no shipped JS-side policy runtime, the demo hard-codes the
equivalent evaluation in `src/main.mjs` with a comment pointing at
the `.policy` file as the source of truth we'd compile from once the
JS-side policy runtime lands. This is the same pattern the plan
doc's Non-goals sanction (see below).

## Success criteria

The Phase-3 kanban rewrite is done when three concrete assertions
hold end-to-end:

1. **Drag-drop persists.** Dragging a card from column A to column B
   fires an `@wasmos/dataset` `update` that mutates the cards table;
   a subsequent `dataset.query` sees the card under column B; a page
   reload lands the card in column B (the mock provider carries its
   state in-memory for the session, and the seed loader honours the
   BroadcastChannel-fanned deltas across reloads within the tab
   group).
2. **Cross-tab sync works.** Two open tabs pointed at the same
   board: a drop in tab A fires a BroadcastChannel message; tab B's
   provider applies the same mutation locally; tab B's board
   re-renders with the card in its new column within one paint
   frame.
3. **Admin-only column rejects a non-admin drop with a visible error
   state.** Signed in as `alice` (member), dropping a card into In
   Review reverts the card to its origin column and shows a toast
   with the exact string "You need admin permission to move cards
   into In Review." Signing in as `carol` (admin) and repeating the
   drop succeeds.

## Non-goals

- **No real-time WebSocket push.** BroadcastChannel is enough for
  the demo's cross-tab story — same-origin, no server. Real cross-
  device sync is a follow-up that swaps the transport for something
  Zenoh / Girder-shaped once that infrastructure lands for browser
  contexts.
- **No card comments.** Comments would need rich-text authoring, and
  the strategy doc's [Notion / Linear later Phase-3 slot](./vela-strategy.md#example-3-notion--linear--jira-style-application--later-phase-3)
  already covers that. Kanban stays plain-text-per-card.
- **No card attachments.** Blob-store WIT hasn't shipped;
  attachments belong with the Notion / CMS landings that need the
  same infrastructure.
- **No multi-board navigation.** One board, `engineering-q3`. The
  router pattern is board-shaped (`/boards/:boardId`), and a future
  landing could seed a second board without changing the runtime —
  but the demo's chrome only shows one.
- **No new WIT interfaces.** Everything composes on shipped
  interfaces — `wasmos:dataset` (read + write), `wasmos:auth/identity`,
  `wasmos:auth/authorization-provider`. If a follow-up demand
  emerged for a new WIT, the plan-doc discipline is to add it here
  first and reject the temptation.
- **No new packages.** All under `examples/vela-kanban/` plus this
  plan doc + a docs sweep. The strategy commits to demonstrating
  what the shipped surface can already do.
- **No JS-side policy runtime.** The `.policy` file lives in the
  example tree as the source of truth; the JS evaluation is
  hard-coded with a `TODO: swap for compiled record once the JS-
  side policy runtime lands` marker. Inventing a JS policy runtime
  just for this demo violates the "no new packages" discipline.
- **No brush-on-line, no drag-drop library, no CRDT.** HTML5
  `draggable="true"` + `dragstart` / `dragover` / `drop` handlers
  are enough. The strategy doc's "React DnD" call-out is the
  *contrast* the demo makes, not a dependency to adopt.

## Cross-links

- [vela-strategy.md §3 Example 2](./vela-strategy.md#example-2-kanban-board-trello-shaped--second-rewrite) —
  the sketch this plan makes concrete.
- [vela-strategy.md §3 preamble](./vela-strategy.md#3-rewrite-famous-web-applications) —
  the "choose rewrites whose essence is what Vela is for" rationale
  that motivates the choice.
- [vela-phase-3-analytics-dashboard.md](./vela-phase-3-analytics-dashboard.md) —
  the parallel plan doc for the first Phase-3 rewrite. This doc
  matches its shape.
- [D-014 progressive reactivity](./decisions.md#d-014) — cross-doc
  cell sync, the reactive substrate for tab-to-tab card moves.
- [D-015 auth](./decisions.md#d-015) + [D-017 policy DSL](./decisions.md#d-017) —
  principal + role + rule authoring.
- [D-018 D3 integration](./decisions.md#d-018) — the write-side
  dataset landing this demo is the first-in-practice consumer of.
- [`packages/dataset/README.md`](../packages/dataset/README.md) — the
  `apply` / `insert` / `upsert` / `update` / `deleteRows` surface.
- [`packages/reactive/src/cross-doc.ts`](../packages/reactive/src/cross-doc.ts) —
  the BroadcastChannel transport the demo uses (via a small direct
  wrapper — the demo's kanban-sync-key isn't a full cell-sync
  handle).
- [`packages/router/README.md`](../packages/router/README.md) — URL
  ↔ view mapping.
- [`crates/wasmos-policy/examples/policy/`](../crates/wasmos-policy/examples/policy/) —
  the reference `.policy` files whose shape this demo's
  `kanban.policy` mirrors.
- [PLAN.md §14.8](../PLAN.md#148-phase-3-kanban-rewrite-shipped) —
  the landing note.
