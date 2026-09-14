# @wasmos/example-notifications-demo

Worked example for [`@wasmos/notifications`](../../packages/notifications/) —
the JS runtime for the `wasmos:notifications` WIT ABI landed as the
last Standard Library component from
[`docs/vela-strategy.md §2`](../../docs/vela-strategy.md).

## Run

```bash
pnpm install
pnpm --filter @wasmos/example-notifications-demo start
```

Then open http://127.0.0.1:5321.

## What it shows

Two panels over one shared in-memory `createInMemoryNotifications`
store:

- **Left** — a compose form. Pick a severity, type a title (and
  optional body / source / action-url), pick a target principal (or
  leave blank for a broadcast), submit. The store fans through every
  open subscription whose principal matches (or every subscription
  when target is blank).
- **Right** — a live inbox subscribed to the principal picked in the
  picker (`alice` / `bob` / `carol`). Unread badge counts unread
  rows for that principal (including broadcasts). Per-row `Mark
  read` / `Delete` controls invoke `store.markRead` /
  `store.deleteNotification`. The `Mark all read` control invokes
  `store.markAllRead(principal)`.

Two ways to see the fan:

1. Post `target=alice`, `severity=success`, `title="Deploy shipped"` —
   inbox shows the row immediately. Switch the picker to `bob` — no
   row. Switch back to `alice` — the row is back (still unread).
2. Post `target=` (blank), `severity=warning`, `title="System
   maintenance"` — every principal on the picker sees the same row.

## Bundle size

Rough measurement (`vite build` output):

```
dist/assets/main-<hash>.js  ≈ 8 KB minified
```

The store + subscribe pull loop + all the DOM wiring for the two
panels fits in ~8 KB minified. `@wasmos/notifications` main entry
contributes ~5 KB min / ~1.6 KB gzipped of that; the rest is the
demo-specific DOM code.

## Design notes

- **Pure client-side, no wasm, no backend.** The reference in-memory
  store is the only substrate.
- **No reactive adapter here.** The reactive-adapter subpath is a
  separate integration path — this demo consumes only the low-level
  `Notifications` async interface. A reactive-adapter demo would swap
  the manual `refreshInbox` + `refreshUnreadBadge` calls for
  `derive`-driven bindings on `notificationCell` +
  `unreadCountCell`.
- **No cross-tab wiring here.** The demo mounts one store per tab
  (a fresh browser tab starts empty). Passing `enableCrossTab: true`
  to `createInMemoryNotifications` would fan every touch across
  every open tab of this origin via BroadcastChannel — see
  [`@wasmos/notifications` README](../../packages/notifications/README.md#cross-tab-fan-out)
  for the mechanics.
