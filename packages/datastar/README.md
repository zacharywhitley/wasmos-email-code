# @wasmos/datastar

Datastar adapter for WasmOS. Peer to `@wasmos/react`, `@wasmos/vue`, `@wasmos/svelte`, `@wasmos/angular`, `@wasmos/htmx`, `@wasmos/elena`. Same substrate (`@wasmos/sdk` primitives, `@wasmos/dom-patcher` patch pump, `subscribePatches` stream); Datastar signals are the framework idiom.

## Fit tier

**Tier 2 — Partial fit** (per [D-007](../../docs/decisions.md#d-007--framework-adapter-fit-tiers-clean--partial--shim)).

Datastar signals are structurally close to `Projection<T>` — `projectionToSignal(projection, { signal? })` bridges cleanly. **But** Datastar's DOM binders (`data-text`, `data-bind`, `data-on-*`) expect to own the templates that `DomPatcher` already owns. The mount root is contested.

### Workaround: siblings only

`DomPatcher` is authoritative over the wasmos-owned subtree. Datastar's binders MUST live on **sibling** elements outside the patcher-owned root, where they track side-channel state (version numbers, status flags, derived UI). Do not sprinkle `data-text` / `data-bind` inside a `<div>` you're about to `mountWasmosView(...)` — the patcher will overwrite them on the first update.

## Public surface

- `projectionToSignal(projection, { signal? })` — bridge a `Projection<T>` into a Datastar-shaped `{ value, subscribe }` signal. Pass `opts.signal` to forward updates onto an existing Datastar signal your app already declared with `data-signals-*`.
- `mountWasmosView(root, config)` — imperative mount. Owns the subtree under `root`, runs the patch pump, delegates `click` on `data-wasmos-command` descendants (via `@wasmos/elena`'s `buildCommand`). Returns a handle with `dispose()`.

Peer dep: `@starfederation/datastar` `>=1.0.0-beta || ^1.0.0` (optional).
