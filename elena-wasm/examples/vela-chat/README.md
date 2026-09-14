# `@wasmos/example-vela-chat`

Phase-3 chat end-to-end demo — the **third Phase-3 rewrite** per
[`docs/vela-phase-3-chat.md`](../../docs/vela-phase-3-chat.md).
Small polished proof that the write-side dataset landing
(2026-08-08), `@vela/router`, `@vela/reactive`'s cross-doc
transport, the D-014 Phase-2 `eventCell` primitive, the auth-
reactive principal + role cells, and the policy DSL compose into a
Slack-shaped chat surface with per-channel membership, presence,
and typing indicators — all reactive across tabs.

## What runs

- **Vite dev server on `:5315`.** No backend, no wasm, no real IdP.
- **Three channels, three fake users, ~18 seed messages.** Seed
  rows live under `seed/` as plain JSON — `users.json` (3),
  `channels.json` (3), `channel-members.json` (7), `messages.json`
  (18). `presence` and `typing` start empty (populated live).
- **Mock `Dataset` provider** — six `createMockDataset` handles
  wrapped by a small BroadcastChannel fan-out (`src/demo-data.mjs`
  `createChatProvider`). Every mutation flowing through
  `dataset.apply` gets tagged with an origin id and shipped to the
  `wasmos-chat-sync` channel; peer tabs replay the same
  `ApplySpec` locally. Reads never broadcast.
- **In-page fake `AuthRuntime`** — three hardcoded users satisfying
  the same `{ getPrincipal, subscribe }` shape `@vela/auth-reactive`
  accepts. `alice` and `bob` are members; `carol` is admin. Only
  `carol` is in the `admins` channel's membership.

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
pnpm -F @wasmos/example-vela-chat dev
# → http://localhost:5315/
```

`pnpm start` and `pnpm dev` are aliases. `pnpm build` produces a
production bundle in `dist/`.

## What a developer sees

Open `http://localhost:5315/`. The page mounts signed in as
`alice` (member) by default. You'll see the standard chat chrome:
channel list on the left, the current channel's message stream +
compose box in the middle, presence + typing sidebar on the right.

Per the plan doc's [`§What a developer sees`](../../docs/vela-phase-3-chat.md#what-a-developer-sees),
five flows exercise the whole stack end-to-end:

### (a) Send a message in one tab, watch it appear in another

Open `http://localhost:5315/` in a second tab. Type into one tab's
compose box, hit Enter. The message appears in the sending tab
immediately; the second tab's message stream reflects the same
message within one paint frame via BroadcastChannel.

Under the hood the send dispatched:

```js
provider.get("messages").apply({
    table: "messages",
    op: { tag: "insert", val: { rows: [ /* one row: id, channel, author, body, ts */ ] } },
});
```

The peer tab's provider receives the `ApplySpec` over the
`wasmos-chat-sync` BroadcastChannel, replays it locally, and the
resulting delta flows to the message-stream subscribe callback the
same way as a local send.

### (b) Start typing → other participants see a typing indicator

Focus the compose box and start typing. The compose's `input`
events feed a `@vela/reactive/event-input` `eventCell`; the
subscriber debounces (~600ms) and upserts:

```js
provider.get("typing").apply({
    table: "typing",
    op: { tag: "upsert", val: {
        rows: [ /* user_id, channel_id, last_typed_at */ ],
        keyColumns: ["user_id", "channel_id"],
    }},
});
```

The peer tab's typing sidebar subscribes to `typing` and shows
"Alice is typing…" for any user whose `last_typed_at` is less than
3s ago and isn't the current user. Stop typing for 3s → indicator
fades (the render tick every second checks the age).

### (c) Presence badge (green dot) reflects who's online

Every 5s (while signed in) the current user upserts their own
`presence` row. The presence sidebar subscribes to `presence` and
shows a green dot for anyone whose `last_seen` is less than 15s
ago, grey otherwise. Close a tab, wait 15s — the badge for that
user goes grey in the still-open tab (which stopped upserting for
that user).

### (d) Unread counts per channel update as messages arrive elsewhere

For each channel the user is a member of but isn't currently
viewing, a reactive counter tallies messages with
`ts > lastSeenForChannel`. On a fresh page load, the counter is
seeded to now — seed messages don't inflate boot-time counts.

When a new message inserts (locally or via the BroadcastChannel-
mirrored write from a peer tab), the target channel's unread
badge ticks up. Clicking a channel navigates
`/channels/<id>` via the router, which advances that channel's
`lastSeen` cursor to the newest known message ts and clears the
badge.

### (e) Admin-only channels reject non-admin senders per policy DSL

Boot default (alice / member). The channel list shows `general`,
`engineering`, and `admins` — the last renders in grey italic
because Alice isn't a member. Click into `admins` (the row still
navigates), then try to send. The send is denied; a toast fires:

> You need to be a member of #admins to send messages there.

Now click **"Sign in as carol (admin)"** at the top of the page.
Carol IS in the `admins` membership. Repeat the send — it
succeeds; the message appears in the stream and fans to any peer
tab pointed at the `admins` channel.

The rule lives at [`policy/chat.policy`](./policy/chat.policy):

```
allow message.send(message)
    if action.target_channel in principal.channel_memberships
```

Because there's no shipped JS-side policy runtime yet, the JS-side
check in `src/main.mjs` `evaluateMessageSend` hard-codes the same
predicate with a `TODO` marker pointing at the `.policy` file.
Same pattern kanban's Non-goals sanction. When a `@vela/policy`
compiled-record consumer lands, the JS function becomes a two-line
call into it and the `.policy` file becomes the sole authoring
surface.

## Notifications

The header carries a **Mentions** bell (`data-testid=notif-bell`)
with an unread count badge. On every send, `message.body` is scanned
for `@username` tokens; each match resolves to a user id (matched
against `id` OR `display_name`, case-insensitive) and receives a
directed notification through `@wasmos/notifications`:

```js
notifications.post({
    severity: "info",
    title: `${author.display_name} mentioned you in #${channel_id}`,
    body: message.body,
    source: "chat",
    targetPrincipal: mentionedUser.id,
    actionUrl: `/channels/${channel_id}?message=${message.id}`,
});
```

- **Self-mention filtered.** `@alice` sent by alice does NOT ping
  alice.
- **Deduplicated.** `@bob @bob` in one message produces ONE
  notification for bob.
- **Cross-tab.** The store is constructed with
  `{ enableCrossTab: true, channelName: "wasmos-vela-chat-notifications" }`
  so a mention sent by alice in tab A appears in bob's bell (tab B,
  same origin, bob signed-in) without a page refresh.
- **Header badge** consumes `unreadCountCell(store, principal.id)`
  from `@wasmos/notifications/reactive-adapter`. Clicking the
  bell opens a dropdown listing recent mentions with a
  "Jump to message" link; the click marks all read and resets
  the badge.

The store is in-memory (no persistence across refresh); a
persistence-backed provider is a follow-up.

## Bundle size

Vite production build (`pnpm build`):

| Asset | Raw | Gzipped |
|-------|-----|---------|
| `dist/index.html` | ~16.5 KB | ~3.0 KB |
| `dist/assets/index-*.js` (whole app) | ~41.5 KB | ~13.2 KB |
| `dist/assets/messages-*.js` (seed JSON) | ~2.6 KB | ~1.0 KB |
| `dist/assets/{users,channels,channel-members}-*.js` (seed JSON) | ~0.65 KB | ~0.37 KB |

Under the plan's ≤20 KB gzipped target — the runtime shell is
~13.2 KB gzipped (baseline was ~10.5 KB; +2.7 KB gzipped covers
`@wasmos/notifications` + reactive-adapter + `@vela/reactive/graph`
sub-entry + the header bell chrome). Still well below the target
budget with room for message editing / reactions.

## Non-goals for this landing

Per the plan doc's [`§Non-goals`](../../docs/vela-phase-3-chat.md#non-goals),
none of the following ship here:

- Message editing / deletion.
- File attachments (blob-store WIT not shipped).
- Threaded replies.
- Emoji reactions.
- Full-text search (needs D-018 full-text-search enabler).
- Message-history pagination.
- Real-time WebSocket push (BroadcastChannel is enough).
- Server-side presence / typing storage (transient tables share
  the durable dataset in the demo).
- A JS-side policy runtime.

## Deferred / follow-ups tracked against this demo

### JS-side policy runtime

Same story as kanban. The `.policy` file is the source of truth;
the JS check in `evaluateMessageSend` is a hand-authored mirror.
A `@vela/policy` package that compiles the DSL to a JS-side
authorization-record consumer would replace the hand-authored
check with a `policy.check("message.send", { target_channel },
principal)` call.

### Real dataset provider + transient-storage split

The demo ships one mock provider across six tables including
transient presence + typing. A production impl would keep
messages / channels / channel_members / users in durable storage
(DuckDB / IndexedDB / Zenoh) and presence + typing in a shorter-
lived tier (Redis / in-memory server actor) so a restart doesn't
leave stale rows visible. Both tiers satisfy the same `Dataset`
interface; the split is caller-side.

### Real dataset transport for cross-device

Cross-tab uses BroadcastChannel — same-origin only. Cross-device
push (Slack's actual case) would swap the transport for
WebSocket / Zenoh / Girder-shaped infrastructure once that's
shipped for the browser context.

### `@vela/identity-local` swap-in

Same shape as the kanban + dashboard demos. Fake in-page runtime
today; the same `{ getPrincipal, subscribe }` shape
`principalCell` accepts.

## Playwright

`tests/browser/vela-chat.spec.ts` — one spec walking the golden
path (mount → send in tab A → tab B sees it → typing indicator
appears on tab B → typing stops → indicator fades → alice send in
`admins` denied with toast → carol send in `admins` succeeds).
Chromium-first per the D-012 cadence; firefox + webkit registered
as follow-ups.

Runs via the standard browser matrix:

```sh
# From tests/browser/
TEST_SPECS=vela-chat pnpm exec playwright test --project=chromium
```

Local `pnpm exec playwright test` OOMs match the D-019 JSPI landing
and the vela-kanban / vela-dashboard landing shape (`exit 137` on
the same test agent). Direct `chromium.launch()` probing bypasses
the runner and confirms every flow works.

## File tour

```
examples/vela-chat/
├── README.md                    ← you are here
├── package.json
├── vite.config.mjs
├── index.html                   ← auth chrome + #chat panels + #toast
├── policy/
│   └── chat.policy              ← membership + admin-only rules (source of truth)
├── seed/
│   ├── users.json               ← 3 rows
│   ├── channels.json            ← 3 rows
│   ├── channel-members.json     ← 7 rows
│   └── messages.json            ← 18 rows
└── src/
    ├── main.mjs                 ← boot: mount, subscribe, send, typing, presence, unread
    └── demo-data.mjs            ← the provider — 6 mock datasets + BroadcastChannel fan-out
```

## Cross-links

- [Phase-3 chat plan](../../docs/vela-phase-3-chat.md) — full
  landing plan + success criteria.
- [Phase-3 kanban plan](../../docs/vela-phase-3-kanban.md) — the
  sibling this demo's shape mirrors.
- [Phase-3 dashboard plan](../../docs/vela-phase-3-analytics-dashboard.md) —
  the earlier sibling.
- [`@wasmos/dataset` write-side landing](../../docs/decisions.md#d-018) —
  the mutation surface this demo is the second-in-practice
  consumer of (kanban being the first).
- [D-014 progressive reactivity](../../docs/decisions.md#d-014) —
  cross-doc cell sync + `eventCell` (Phase-2 delegated-input-
  event primitive the typing indicator uses).
- [D-017 policy DSL](../../docs/decisions.md#d-017) — the DSL the
  `.policy` file is authored in.
- [`packages/router/README.md`](../../packages/router/README.md) —
  URL ↔ current-channel mapping.
