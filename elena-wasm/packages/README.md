# Packages

The JavaScript side of the WasmOS stack. Layered per [D-003](../docs/decisions.md#d-003):

```
Application code
     │
     ▼
Framework adapter    (@wasmos/elena, future @wasmos/react|vue|svelte)
     │
     ▼
@wasmos/sdk          — boot + primitives + convenience root + reactive helpers
     │
     ▼
@wasmos/protocol     — WIT-generated bindings (wire types + client stubs)
     │
     ▼
@tegmentum/wasmos-browser  — runtime-guest boot scaffold (upstream)
```

## Package roles

- **`@wasmos/sdk`** — the framework-agnostic developer surface. Boots WasmOS in-page (or later, connects to a remote capsule), owns command dispatch, patch-stream consumption, view-session teardown. Used directly for prototyping; wrapped by adapters otherwise.
- **`@wasmos/elena`** — first-party framework adapter. Wraps `@wasmos/sdk` into Elena's mixin idiom (`class extends WasmOSView(Elena(HTMLElement))`). Peer alongside future `@wasmos/react`, `@wasmos/vue`, `@wasmos/svelte`.
- **`@wasmos/dom-patcher`** — framework-neutral patch applier. Used by every adapter. Two-phase apply, focus-preserving move, security allow-list, rAF batching.
- **`@wasmos/protocol`** — generated JS bindings for `wasmos:ui/reactive-view` from `wit/browser-ui.wit`. Regenerate via `just gen-protocol` on any WIT change.
- **`@wasmos/test-harness`** — Playwright fixtures for integration tests.

## Positioning

Per [wasmos-ecosystem-strategy.md](../docs/wasmos-ecosystem-strategy.md), WasmOS is the runtime platform; Vela is the eventual first-party framework. The current packages are Vela-in-embryo:

- `@wasmos/sdk` is the substrate any future JS framework would consume.
- `@wasmos/elena` is the first-party adapter demonstrating the shape.
- React/Vue/Svelte adapters, when they land, will be peers to `@wasmos/elena` — not competitors to a monolithic "Vela framework."

The success of `@wasmos/sdk` should not depend on the success of any single adapter above it.
