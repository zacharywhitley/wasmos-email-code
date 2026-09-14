# @wasmos/svelte

Svelte adapter for WasmOS. Peer to `@wasmos/react`, `@wasmos/vue`, `@wasmos/angular`, `@wasmos/elena`, `@wasmos/htmx`. Same substrate (`@wasmos/sdk` primitives, `@wasmos/dom-patcher` patch pump, `subscribePatches` stream); Svelte's `Readable` store contract is the framework idiom.

## Fit tier

**Tier 1 — Clean fit** (per [D-007](../../docs/decisions.md#d-007--framework-adapter-fit-tiers-clean--contested--shim)).

Svelte's `Readable<T>` store contract is literally `{ subscribe(listener): unsubscribe }` — the exact shape `Projection<T>` already exposes. `DomPatcher` owns the mount subtree without contention from Svelte's compiler because the wasmos root is treated as an opaque foreign subtree.

## Public surface

- `useWasmOSSession(config)` — returns a `Readable`-shaped `ViewConnection` handle plus reactive `ready` / `error` stores.
- `projectionAsStore(projection)` — bridge `Projection<T>` into a Svelte `Readable`.

Peer dep: `svelte` `^4 || ^5`.
