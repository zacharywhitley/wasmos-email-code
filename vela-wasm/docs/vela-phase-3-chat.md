# Phase-3 rewrite plan — chat / channel

**Status:** planning, 2026-08-08
**Depends on:** [D-013](./decisions.md#d-013), [D-014](./decisions.md#d-014), [D-015](./decisions.md#d-015), [D-016](./decisions.md#d-016), [D-017](./decisions.md#d-017), [D-018](./decisions.md#d-018)
**Positions:** [vela-strategy.md §3](./vela-strategy.md#3-rewrite-famous-web-applications) — the third Phase-3 rewrite (sibling of the shipped analytics-dashboard + kanban rewrites).

## Preamble

A Slack-shaped chat / channel view is the third Phase-3 rewrite
because it drives the write-side dataset + cross-doc reactive glue
at a **higher fan-out density** than either sibling. The dashboard's
essence is subscribed reads over shared filter state; kanban's
essence is one write per user gesture propagating to every viewer;
chat's essence is *every keystroke and every read-cursor advance*
being observable state that other viewers react to in real time.
Message send, unread-count bookkeeping, presence heartbeat, and
transient typing indicators each fan a change from one user's view
to N other views without any bespoke WebSocket glue — the same
`@wasmos/dataset` write + `@vela/reactive/cross-doc` transport
kanban leaned on, exercised over a schema with four times the
per-second write volume.

Chat stays small on the outside: three channels, three users,
~15-25 seed messages, one screen. But its reactive density is the
highest of the three Phase-3 rewrites shipped so far — each user
action fans changes to N other users' views in real time, and the
UI's job is to keep every one of those views legibly current
without a dedicated realtime tier. That's the composition test.

The strategy doc's [§3 preamble](./vela-strategy.md#3-rewrite-famous-web-applications)
frames the criterion: pick rewrites whose essence is what Vela is
for. Chat's essence — mutable shared conversation state, per-role
channel permissions, transient presence + typing bookkeeping,
optimistic-send + cross-tab mirror — maps 1:1 onto the shipped
infrastructure. Nothing new to ship infrastructure-wise; the demo
composes what's there.

## What a developer sees

Open the demo at `http://localhost:5315/`. The page mounts signed
in as `alice` (member) by default. You'll see the standard chat
chrome: a channel list on the left (with unread badges), the
current channel's message stream + a compose box on the right, and
a presence + typing sidebar at the far right. Five flows exercise
the whole stack end-to-end:

- **(a) Send a message in one tab, watch it appear in another.**
  Type into the compose textarea, hit Enter. The message appears
  in the current tab immediately; a second tab pointed at the same
  channel sees the same message land within one paint frame via
  the `BroadcastChannel("wasmos-chat-sync")` fan-out — the same
  transport shape the kanban demo uses, keyed on the chat
  namespace.

- **(b) Start typing → other participants see a typing
  indicator.** The compose textarea's `input` events fan through
  `eventCell` (delegated); the debounced handler upserts a row
  into the `typing` table (`user_id`, `channel_id`,
  `last_typed_at`). The typing sidebar subscribes to `typing` and
  renders "Alice is typing…" for any user whose `last_typed_at` is
  less than 3s ago and isn't the current user. Stop typing for
  three seconds, indicator fades.

- **(c) Presence badge (green dot) reflects who's online.** Every
  ~5 seconds the current user upserts their own `presence` row
  (`user_id`, `last_seen`). Every participant's badge shows a
  green dot when their `last_seen` is less than 15s ago, grey
  otherwise. Close a tab, wait a beat — the badge for that user
  goes grey in the still-open tab.

- **(d) Unread counts per channel update as messages arrive
  elsewhere.** For each channel the user is a member of but is not
  currently viewing, a reactive cell counts messages with
  `ts > lastSeenForChannel`. When a new message inserts (locally
  or via the BroadcastChannel-mirrored write from another tab),
  the count on the channel-list badge ticks up. Clicking a channel
  advances that channel's `lastSeen` cursor and the badge clears.

- **(e) Admin-only channels reject non-admin senders per policy
  DSL.** The `admins` channel has only Carol in its membership.
  Sign in as Alice (member), select `admins` via the channel-list
  link, try to send — the send is denied per the
  `chat.policy` rule and a toast fires with the exact
  message. Sign in as Carol (admin), same send succeeds.

## Components

Enumerating what this composes. **Every dependency is already
shipped;** no infrastructure gaps.

- **`@wasmos/dataset`** — `apply` verb with `insert` / `upsert` /
  `update` / `deleteRows` wrappers (shipped 2026-08-08 per D-018
  Phase-3 write-side). The mock provider's write path fans deltas
  through the same subscription channel a read-side subscribe
  uses. Chat exercises this on five tables (`users`, `channels`,
  `channel_members`, `messages`, `presence`, `typing`) — kanban
  exercised it on one.
- **`@vela/reactive`** — `derive`, `effect`, and the D-014 Phase-2
  extensions. Chat uses `eventCell` from `@vela/reactive/event-input`
  for the typing-indicator wiring (delegated `input` events on the
  compose textarea → cell → debounced upsert).
- **`@vela/reactive/cross-doc`** — BroadcastChannel transport
  shape. Chat uses the same direct-wrapper pattern kanban does
  (the wire unit is an `ApplySpec`, not a cell value).
- **`@vela/auth-reactive`** — `principalCell` + `roleCell` gate
  the "am I in this channel's membership" derived reactor and the
  admin-only-channel policy check.
- **`@vela/router`** — URL ↔ current-channel mapping
  (`/channels/:channelId`). Navigation switches channel; refresh
  preserves.
- **`@vela/identity-local`** — dependency-only in this landing;
  the demo's fake in-page runtime matches the same shape the swap
  a real deployment would use.
- **`@wasmos/auth`** — the `Principal` shape the runtime consumes.
- **`crates/wasmos-policy`** — the DSL the send + read rules are
  authored in. The `.policy` file lives in the example tree; the
  JS-side runtime hard-codes the equivalent evaluation because
  there is no JS-side policy runtime yet (see Non-goals) — the
  same pattern kanban sanctioned.

## Data model

Chat runs a mock provider — same shape as kanban's, one
`createMockDataset` handle per table wrapped by a
BroadcastChannel-based fan-out on `apply`. Six tables live in the
seed:

```
users
  id                TEXT PRIMARY KEY
  display_name      TEXT
  role              TEXT   -- 'member' or 'admin'

channels
  id                TEXT PRIMARY KEY
  title             TEXT
  admin_only        BOOLEAN

channel_members
  channel_id        TEXT
  user_id           TEXT
  -- (channel_id, user_id) forms the effective key

messages
  id                TEXT PRIMARY KEY
  channel_id        TEXT
  author_id         TEXT
  body              TEXT
  ts                TEMPORAL

presence
  user_id           TEXT PRIMARY KEY
  last_seen         TEMPORAL

typing
  user_id           TEXT
  channel_id        TEXT
  last_typed_at     TEMPORAL
  -- (user_id, channel_id) upsert key
```

Seed rows: 3 channels (`general`, `engineering`, `admins`), 3
users (`alice` + `bob` as members, `carol` as admin), a
channel-members table putting alice/bob/carol in `general` +
`engineering` and only carol in `admins`, ~15-25 seed messages
distributed across the two open channels, an empty `presence`
table (seeded live), and an empty `typing` table (seeded live).

The tables the demo mutates:

- `messages` — one `insert` per send (via `@wasmos/dataset`
  `insert` wrapper).
- `presence` — one `upsert` per heartbeat interval.
- `typing` — one `upsert` per debounced input event.

## Policy

The policy file (`examples/vela-chat/policy/chat.policy`) authors
the send + read rules. Full source:

```
policy "chat" version "0.1.0" {
    # Anyone with a role attached can read messages from a
    # channel they're a member of. The runtime packs the target
    # channel id into `action.target_channel` before evaluation.
    allow message.read(message)
        if action.target_channel in principal.channel_memberships

    # Symmetric on send: you can send to a channel you're a
    # member of. Non-membership handles the admin-only channel
    # case implicitly — non-admins aren't in the `admins`
    # channel's membership, so the send is denied.
    allow message.send(message)
        if action.target_channel in principal.channel_memberships

    # Explicit clarity for the admin-only channel: a join
    # attempt against a channel whose id starts with "admin" is
    # allowed only if the caller's role is "admin". Not wired
    # into the UI in this landing (the demo doesn't grow a
    # join-channel affordance); documents the rule shape a
    # future authoring UI would consult.
    allow channel.join(channel)
        if action.target_channel != "admins"
        or principal.role == "admin"
}
```

The runtime consults `message.send` client-side on every send.
Because there is no shipped JS-side policy runtime, the demo
hard-codes the equivalent evaluation in `src/main.mjs` with a
`TODO` pointing at the `.policy` file as the source of truth
we'd compile from once the JS-side policy runtime lands. Same
pattern the kanban plan doc's Non-goals sanction.

## Success criteria

The Phase-3 chat rewrite is done when three concrete assertions
hold end-to-end:

1. **Message send fans to a second tab within one paint frame via
   BroadcastChannel.** A send in tab A (currently viewing
   `general`) fires an `insert` on `messages`; the write commits;
   the BroadcastChannel-fanned `ApplySpec` re-runs locally in
   tab B; tab B's message-stream subscription re-renders with the
   new message inside one animation frame.
2. **Typing indicator appears + fades on the other tab.** Alice
   types in tab A; tab B's typing sidebar shows "Alice is
   typing…"; alice stops for three seconds; the indicator
   disappears.
3. **Admin-only channel rejects non-admin send with a visible
   toast.** Signed in as `alice` (member), sending in `admins`
   (Alice is not in its membership) reverts + surfaces a toast
   with the exact string "You need to be a member of #admins to
   send messages there." Signing in as `carol` (admin) and
   repeating the send succeeds; the message appears in the stream.

## Non-goals

- **No message editing / deletion.** A future landing would grow
  an edit affordance + `dataset.update("messages", ...)`. Kept
  documented so the swap is a mechanical extension.
- **No file attachments.** Blob-store WIT hasn't shipped — the
  same reason kanban listed for no card attachments. The
  attachments story lands with the same infrastructure the
  Notion / CMS rewrites need.
- **No threaded replies.** A `parent_message_id` column + a
  thread-view drawer would double the surface area without
  demonstrating anything the flat stream doesn't already.
- **No emoji reactions.** A `reactions` table (`message_id`,
  `user_id`, `emoji`) is trivial to add; excluded to keep the
  landing focused.
- **No search.** Full-text search over messages needs the D-018
  full-text-search enabler landing that hasn't shipped for the
  browser context. Documented as blocking the search affordance.
- **No message history pagination.** Fixture data (~15-25
  messages) fits on one screen. A real deployment paginates
  through `subscribe` with a `LIMIT` clause + a
  `loadOlder(before: ts)` command.
- **No real-time WebSocket push.** BroadcastChannel is enough for
  the demo's cross-tab story — same-origin, no server. Real
  cross-device push is a follow-up that swaps the transport for
  Zenoh / Girder-shaped infrastructure once that's shipped for
  browser contexts.
- **Presence + typing are TRANSIENT** — in the demo they live in
  the same mock dataset alongside the durable tables (`messages` /
  `channel_members` / etc.). A production impl would run them
  through shorter-lived storage (Redis / an in-memory server-side
  actor) so a crashed server doesn't leave stale presence rows
  visible to callers. Kept documented so the split is legible to
  a reviewer.
- **No new WIT interfaces.** Everything composes on shipped
  interfaces — `wasmos:dataset` (read + write), `wasmos:auth/identity`,
  `wasmos:auth/authorization-provider`. Same discipline the kanban
  plan committed to.
- **No new packages.** All under `examples/vela-chat/` plus this
  plan doc + a docs sweep. The strategy commits to demonstrating
  what the shipped surface can already do.
- **No JS-side policy runtime.** The `.policy` file lives in the
  example tree as the source of truth; the JS evaluation is
  hard-coded with a `TODO: swap for compiled record once the JS-
  side policy runtime lands` marker. Same rationale kanban gave.

## Cross-links

- [vela-strategy.md §3](./vela-strategy.md#3-rewrite-famous-web-applications) —
  the "choose rewrites whose essence is what Vela is for"
  rationale that motivates picking chat as the third target.
- [vela-phase-3-kanban.md](./vela-phase-3-kanban.md) — the sibling
  plan doc this one matches in shape.
- [vela-phase-3-analytics-dashboard.md](./vela-phase-3-analytics-dashboard.md) —
  the deeper sibling plan doc.
- [D-014 progressive reactivity](./decisions.md#d-014) — the
  reactive substrate, including the Phase-2 `eventCell` extension
  the typing indicator uses.
- [D-015 auth](./decisions.md#d-015) + [D-017 policy DSL](./decisions.md#d-017) —
  principal + role + rule authoring.
- [D-018 D3 integration](./decisions.md#d-018) — the write-side
  dataset landing this demo is the second-in-practice consumer of
  (kanban being the first).
- [`packages/dataset/README.md`](../packages/dataset/README.md) — the
  `apply` / `insert` / `upsert` / `update` / `deleteRows` surface.
- [`packages/reactive/src/cross-doc.ts`](../packages/reactive/src/cross-doc.ts) —
  the BroadcastChannel transport shape (chat uses a direct
  wrapper — the wire unit is an `ApplySpec`, not a cell value).
- [`packages/reactive/src/event-input.ts`](../packages/reactive/src/event-input.ts) —
  `eventCell`, the delegated-input-event primitive the typing
  indicator subscribes to.
- [`packages/router/README.md`](../packages/router/README.md) —
  URL ↔ current-channel mapping.
- [PLAN.md §14.8](../PLAN.md#148-phase-3-kanban-rewrite-shipped-2026-08-08) —
  the sibling kanban landing this one extends.
