# @wasmos/elena

First-party Elena adapter for WasmOS. Peer to `@wasmos/react`, `@wasmos/vue`, `@wasmos/svelte`, `@wasmos/angular`, `@wasmos/htmx`. Same substrate (`@wasmos/sdk` primitives, `@wasmos/dom-patcher` patch pump, `subscribePatches` stream); Elena signals + mixin idiom.

## Fit tier

**Tier 1 — Clean fit** (per [D-007](../../docs/decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim)).

Elena signals dispatch through the same `subscribe(listener)` callback shape `Projection<T>` exposes. `DomPatcher` owns the mount subtree without contention from Elena's tagged-template renderer — the adapter's `WasmOSView` mixin takes over `connectedCallback` and hands the mount root to the patcher.

Elena is the first-party adapter, but per D-004 it does not hold a privileged place in the substrate — every framework goes through the same `@wasmos/sdk` primitives; Elena is one adapter among peers.

## Public surface

- `WasmOSView(Elena(HTMLElement))` — mixin. Static `wasmos = { component, projection, commandEvents }` config on the subclass.
- `startPump(session, root)` — DOM-patcher-flavoured `Projection<DomState>` specialization used inside the mixin; exported for consumers wiring their own component element.

Peer dep: `@elenajs/core` `^1`.
