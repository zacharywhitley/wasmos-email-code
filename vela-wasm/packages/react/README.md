# @wasmos/react

React adapter for WasmOS. Peer to `@wasmos/vue`, `@wasmos/svelte`, `@wasmos/angular`, `@wasmos/elena`, `@wasmos/htmx`. Same substrate (`@wasmos/sdk` primitives, `@wasmos/dom-patcher` patch pump, `subscribePatches` stream); React's `useSyncExternalStore` is the framework idiom.

## Fit tier

**Tier 1 — Clean fit** (per [D-007](../../docs/decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim)).

React's `useSyncExternalStore` was designed for exactly the `Projection<T>` contract — `subscribe(listener)` + a sync `getSnapshot()`. `DomPatcher` owns the mount subtree without contention from React's reconciler because the `<WasmOSView>` component hands its root `HTMLElement` over to the patcher for the entire mount lifetime.

## Public surface

- `useWasmOSSession(config)` — hook that returns a live `ViewConnection` (via `mountViewIdempotent`, per [D-005](../../docs/decisions.md#d-005)), plus `ready` / `error` state.
- `WasmOSView` — component that owns the mount root and drives the patch pump. Consumers render inside it.
- `useProjection(projection)` — thin `useSyncExternalStore` wrapper around `Projection<T>`.

Peer dep: `react` `^18 || ^19`.
