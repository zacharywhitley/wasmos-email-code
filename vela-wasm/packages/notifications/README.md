# @wasmos/notifications

JS runtime for the `wasmos:notifications` WIT ABI — a portable
notifications surface with six verbs (`post` / `markRead` /
`markAllRead` / `listNotifications` / `deleteNotification` /
`subscribe`), an in-memory reference provider mirroring the Rust
`crates/wasmos-notifications` reference, cross-tab fan-out via
BroadcastChannel, and an optional `@vela/reactive` adapter.

Landed as the last Standard Library component from
[`docs/vela-strategy.md §2`](../../docs/vela-strategy.md) — sibling
of forms / tables / authentication / filesystem / charts / terminal.

## Install

```bash
pnpm add @wasmos/notifications @wasmos/protocol
# optional — only if the reactive-adapter subpath is used:
pnpm add @vela/reactive
```

`@vela/reactive` is a soft peer dep — the main entry never imports
it, so a page that doesn't use the reactive adapter never pulls it
into its bundle.

## Post + subscribe — the minimal shape

```ts
import { createInMemoryNotifications } from "@wasmos/notifications";

const store = createInMemoryNotifications();

// A component subscribes for the current user.
const sub = store.subscribe("alice");
(async () => {
  while (true) {
    try {
      const n = await sub.next();
      console.log(`[${n.severity}] ${n.title}`);
    } catch {
      break; // subscription closed
    }
  }
})();

// Some other component posts a notification.
await store.post({
  severity: "info",
  title: "Deploy shipped",
  body: "vela-notifications is live on production.",
  source: "ci",
  targetPrincipal: "alice",
  actionUrl: "/deploys/latest",
});
```

Every accepted `post` fans through every open subscription whose
principal matches `targetPrincipal` — OR every subscription when
`targetPrincipal` is `undefined` (broadcast).

## Cross-tab fan-out

Two browser tabs sharing a page can share one logical notifications
store by wiring in a BroadcastChannel:

```ts
// Tab A:
const store = createInMemoryNotifications({ enableCrossTab: true });
// Tab B: same origin, same channel name, same store from Tab B's POV.
const store = createInMemoryNotifications({ enableCrossTab: true });
```

Every `post` / `markRead` / `markAllRead` / `deleteNotification` on
one tab replays on every other tab; every subscribe in every tab
sees the fan.

For programmatic control (a specific BroadcastChannel name, an
injected mock for tests), pass `channel` or `channelName` explicitly:

```ts
const store = createInMemoryNotifications({
  channelName: "my-app-notifications",
});
```

The default channel name is `"wasmos-notifications-sync"` — a page
that hosts multiple independent notification stores at the same
origin overrides with a per-store name.

## Reactive adapter (optional)

The `@wasmos/notifications/reactive-adapter` subpath ships two
`ReadonlyCell<T>` bridges against `@vela/reactive`'s graph:

- `notificationCell(store, principal)` — latest notification (or
  `null` if none has arrived yet), suitable as a `derive` /
  `effect` / `compute` dep.
- `unreadCountCell(store, principal)` — count of unread rows for
  the principal (initial value is the store's pre-existing
  unread count; bumps on every new unread arrival).

Both cells for the same (store, principal) share ONE underlying
`store.subscribe`; a page with a toast surface + an inbox pane +
a badge count pays for one subscribe.

```ts
import { notificationCell, unreadCountCell }
  from "@wasmos/notifications/reactive-adapter";
import { derive } from "@vela/reactive";

const latest = notificationCell(store, "alice");
const count  = unreadCountCell(store, "alice");

// Render the latest into a #toast element.
derive({
  from: [latest],
  do(n) {
    const el = document.querySelector("#toast")!;
    el.textContent = n ? `[${n.severity}] ${n.title}` : "";
  },
});

// Bind the count to a badge.
derive({
  from: [count],
  do(n) {
    const badge = document.querySelector("#badge")!;
    badge.textContent = n > 0 ? `${n}` : "";
    badge.classList.toggle("has-unread", n > 0);
  },
});

// On teardown:
latest.dispose();
count.dispose();
```

### `resetUnreadCount` after `markRead` / `markAllRead`

The subscribe stream doesn't currently signal read-flag transitions
on already-delivered notifications. A caller who uses
`unreadCountCell` alongside `markRead` / `markAllRead` calls
`resetUnreadCount(store, principal)` after those operations so the
cell reflects the new state:

```ts
import { resetUnreadCount } from "@wasmos/notifications/reactive-adapter";

await store.markAllRead("alice");
await resetUnreadCount(store, "alice"); // count cell drops to 0
```

## Worked example — post + subscribe + broadcast

See `examples/notifications-demo/` for a small worked example:
two panels, one posting form + one live-updated list keyed to a
principal, running on `:5321`.

## Design commitments

- **In-memory reference only.** A persistence-backed provider
  (`@wasmos/notifications-dataset` — TBD) will ship as a sibling
  package.
- **No authz at this layer.** `NotificationPermissionDeniedError`
  exists for wrapping providers integrated with D-016 / D-017
  policy — the reference impl trusts its caller.
- **Broadcast is opt-in via `targetPrincipal: undefined`.** Most
  posts target specific principals; a broadcast is the explicit
  "everyone should see this" shape.
- **Read state is per-notification-record (v0.1).** A broadcast
  marked read by user A is also read by user B. Documented on the
  WIT; a v0.2 revision could carry per-recipient read state.
- **No push transport.** Cross-tab via BroadcastChannel; cross-node
  is a follow-up landing.
- **No TTL / grouping / snoozing.** All out of v0.1 scope.

## Bundle size

Main entry (`@wasmos/notifications`): ~5 KB minified, ~1.6 KB
gzipped. No runtime deps beyond the `@wasmos/protocol` peer.

Reactive adapter (`@wasmos/notifications/reactive-adapter`): ~2 KB
minified, ~0.9 KB gzipped. Pulls `@vela/reactive/graph` (the tiny
sub-entry, not the full runtime).

## API

Type surface + verb signatures mirror the WIT record + trait in
`wit/deps/wasmos-notifications/notifications.wit` and the Rust
reference in `crates/wasmos-notifications`. Consult the WIT file's
module-doc for the design commitments and each verb's docstring for
the semantics.
