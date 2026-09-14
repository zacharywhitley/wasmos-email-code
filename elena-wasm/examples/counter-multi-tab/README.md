# counter-multi-tab — D-006 cross-tab clause (Phase-1 bridge)

Two INDEPENDENT browser tabs share a single logical counter instance via
the D-006 `instance-name` field. Increment in tab A, tab B ticks.

## Why this needs a bridge in Phase 1

D-006 says: two attaches on the same `(instance-name, security-scope)`
resolve to the same capsule-side instance. That is trivially true when
both attaches happen inside **one browser tab** — the multi-view demo
(`examples/counter-multi-view`, port 5183) uses that same clause to share
state between two `<div>`s driven by one wasm module.

Cross-tab is different. In Phase 1 the "capsule" IS the wasm component,
and each browser tab instantiates its own runtime-guest and its own
counter component. The counter's `REGISTRY` is a wasm `thread_local!`
`HashMap` (`crates/wasmos-ui-test-components/src/lib.rs`) — one map per
module, so each tab has an independent registry keyed by `instance-name`.
Two tabs saying `instance-name = "shared"` get two independent shared
states, one per tab.

The long-term fix is capsule-side: the capsule moves out of the tab (a
service, a `SharedWorker`, a Continuity backend), both tabs speak to it,
D-006 resolves on the capsule and the guarantee holds structurally. This
demo does not implement that — it implements a **Phase-1 stand-in** that
keeps two tab-local capsules in lockstep by broadcasting every user
command.

## What the bridge does

The `bridgeSessionAcrossTabs` helper (`packages/sdk/src/cross-tab.ts`)
wraps a session:

- `bridge.dispatch(cmd)` runs `session.command(cmd)` locally AND posts
  the command to peer tabs.
- Peer tabs receive the command via SSE and replay it against their
  local session — their capsule ticks by the same amount.

The counter's reducer is pure over `(current_value, command_payload)`:
same input, same state transition on every tab. The demo does not use
`expectedVersion` because each tab has an independent version counter.

## Transport

An SSE relay served by this example's Vite dev server:

- `POST /_wasmos/cross-tab?key=X&origin=Y` — fan out a command to peers
  on key `X`, excluding origin `Y`.
- `GET /_wasmos/cross-tab?key=X&origin=Y` — SSE stream of peer commands.

SSE is picked over `BroadcastChannel` / `SharedWorker` because those are
scoped to one browser profile, while `browser.newContext()` (the
Playwright pattern for testing genuinely-separate tabs) uses one profile
per context. The relay works over the network, so any two clients that
can reach the dev server can peer.

## Running

```
just example-counter-multi-tab
```

Then open `http://127.0.0.1:5190` in two tabs and click Increment in
either. The other tab ticks.

## The test

`tests/browser/counter-multi-tab.spec.ts` opens two `browser.newContext()`
sessions against the same page, waits for both to boot, and verifies that
increments in context A show up in context B (and vice versa).

## When this bridge goes away

When the capsule lives out-of-tab (SharedWorker for same-origin,
Continuity backend for cross-device), `bridgeSessionAcrossTabs` is no
longer needed — both tabs' `session.command` calls hit the same capsule
directly, D-006 resolves once, and the state is genuinely shared. At
that point `packages/sdk/src/cross-tab.ts` is deleted and this demo
becomes a straight `mountView` + button-wiring example.
