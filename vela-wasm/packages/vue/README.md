# @wasmos/vue

Vue adapter for WasmOS. Peer to `@wasmos/react`, `@wasmos/svelte`, `@wasmos/angular`, `@wasmos/elena`, `@wasmos/htmx`. Same substrate (`@wasmos/sdk` primitives, `@wasmos/dom-patcher` patch pump, `subscribePatches` stream); Vue's `customRef` is the framework idiom.

## Fit tier

**Tier 1 — Clean fit** (per [D-007](../../docs/decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim)).

Vue's `customRef` maps 1:1 onto `Projection<T>`: track on read, trigger on the projection's `subscribe`. `DomPatcher` owns the mount subtree without contention from Vue's template compiler because the mount root is handed to the patcher and Vue is told not to reconcile inside it.

## Public surface

- `useWasmOSSession(config)` — composable returning a live `ViewConnection` plus reactive `ready` / `error` refs.
- `projectionAsRef(projection)` — bridge `Projection<T>` into a Vue `customRef`.

Peer dep: `vue` `^3.4`.
