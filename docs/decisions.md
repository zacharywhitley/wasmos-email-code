# Resolved Architectural Decisions

A running log of decisions that resolve ambiguity between design docs.
Each decision names the docs it affects and the alternatives it closes.

---

## D-001 — Capsule ↔ browser boundary: "capsule lives away, browser is thin"

**Status:** accepted, 2026-08-03
**Affects:** [vision-elena-wasmos.md](./vision-elena-wasmos.md), [vela-capsules.md](./vela-capsules.md), [vela-framework.md](./vela-framework.md)

### Decision

An application is a **per-user capsule hosted on the edge/server** plus a **thin browser shell** that hosts UI components and proxies `@wasmos/sdk` calls to the capsule over a persistent connection.

- The capsule migrates via [wasm-continuity](https://github.com/…) across server-side nodes (edge → cloud → another edge).
- The capsule does **not** migrate into the browser (day-one story).
- The browser shell hosts UI components and Elena-style reactive state as **projections** of capsule state — not as a peer capsule.
- Every `@wasmos/sdk` call from browser JS crosses the wire to the capsule; consistent with the async-first surface.

### Closed alternatives

- **Option B — one capsule that moves everywhere including into the browser.** Deferred. Requires wasm-continuity to handle the browser case (hardest), plus a security story for capability revocation on relocation into a user-controlled environment. Not a day-one shape.
- **Option C — no monolithic capsule; graph of components with per-component placement.** Deferred as a migration target. A→C is additive: browser-hosted UI components in A become `placement=browser, mandatory` components in C. Same on-disk shape can carry per-component placement metadata later without breaking A-shaped apps.

### Consequences

- **`@wasmos/sdk` is async-first.** Every call may cross the wire. Sync surfaces (Elena signal reads, DOM property accessors) read from an in-memory projection the async layer maintains. Resolves the sync/async question in [vela-framework.md](./vela-framework.md).
- **Two component shapes.** A "Vela component" on disk contains a UI side (browser-hosted, renders, local reactive state) and a capsule side (capsule-hosted, owns durable state, exposes WIT interfaces). Not every component needs both; a pure UI widget has no capsule side and a headless service has no UI side. This frames [D-002](#d-002).
- **Offline-first is a Phase-2+ feature.** Not blocked-forever — a future browser-hosted capsule adds the missing piece — but not on the critical path for early demos.
- **Session state ownership is unambiguous.** Capsule owns durable/session/subscription state. Browser owns transient UI state and projections. The "database owns facts, capsule owns activity" split from [vela-capsules.md](./vela-capsules.md) applies as-is; the browser shell doesn't complicate it.

### Consequences for what's already built

- `@wasmos/browser`'s runtime-guest is the browser-shell substrate. The counter demo's `ViewConnection` (mount/method-call/detach) is exactly the shape of "browser calls capsule" in miniature — the capsule side happens to be co-located in the same runtime today, but the wire shape is the same.
- The `subscribePatches` stream gap ([packages/browser/src/connection.ts:127](../packages/browser/src/connection.ts)) is the piece that turns "browser calls capsule" into "browser observes capsule state changes." Ranked high on the near-term list precisely because A depends on the browser observing capsule state reactively.

---

## D-002 — Vela component on-disk shape: split UI/capsule sides with a WIT wire

**Status:** accepted, 2026-08-03
**Affects:** [vela-strategy.md](./vela-strategy.md), [vela-framework.md](./vela-framework.md)
**Depends on:** [D-001](#d-001)

### Decision

A Vela component is a directory containing up to three parts: a UI side, a capsule side, and a WIT interface between them.

```
counter/
  counter.wit           # the ONLY wire between UI and capsule sides
  vela.toml             # manifest: imports, capabilities, entry points
  ui/                   # optional; browser-hosted Wasm component
    counter.html
    counter.css
    <language-source>   # Rust / Zig / Mohabi-JS / anything targeting Wasm
  capsule/              # optional; capsule-hosted Wasm component
    <language-source>   # any language targeting Wasm
    schema.sql          # optional durable-state schema
    capabilities.toml   # what the capsule needs
```

- **Pure UI widget** — has `ui/` but no `capsule/`. Renders local state; no durable ownership. The strategy doc's `<Button>` shape.
- **Headless service** — has `capsule/` but no `ui/`. Exposes WIT to other components; renders nothing. The `NotificationService` shape.
- **Full component** — has both sides. UI side calls capsule side through `counter.wit` via `@wasmos/sdk`. The strategy doc's `<DataTable>`, `<Login />`, `<FileExplorer />` shape.

Both sides compile to Wasm components at runtime; each side is instantiated in its respective host (browser shell for `ui/`, capsule host for `capsule/`).

### Closed alternatives

- **Shape 2 — unified `.vela` source, tooling splits at build time.** Deferred. Becomes buildable later as a source-to-source transform *onto* Shape 1 once the DX pattern stabilizes. Doesn't need to exist to start, and adding a new source syntax now would delay every downstream deliverable.
- **Shape 3 — component = capsule only; UI is just JSX/HTML consuming it.** Rejected. Loses the strategy doc's core differentiator that a component ships its own UI, schema, capabilities, and permissions as one unit. Without that, we're back to "React components that call APIs."

### Consequences

- **`counter.wit` is a hard invariant.** No shared memory, callback pointers, or ambient state between UI and capsule sides. Physical directory separation + WIT-only wire keeps the "capsule owns activity" boundary from [D-001](#d-001) enforceable.
- **UI side gets a WIT interface too** — for props/events between parent and child UI components. Symmetric to capsule-side WIT; both use the same generator.
- **Composition is manifest-declared.** `vela.toml` lists imports (`"wasmos:auth/session" = "^1.0"`); the build resolves them; runtime wires them at instantiation.
- **Language-neutral by construction.** UI side and capsule side can each be any language that produces a Wasm component. Today: Rust. When Mohabi ships: JavaScript. When someone ports Zig: Zig. The framework doesn't prescribe.
- **Existing packages become the substrate.** Today's counter is already Shape-1-like: `wit/` + `crates/wasmos-ui-test-components/` (UI side, produces Wasm) with the capsule side merged into the same component (because the counter's "capsule" fits inline). The generalization is separating the two sides into their own directories with the WIT between them.

### Follows-from

- **`@wasmos/sdk` shape ([D-003](#d-003)) has to speak both sides.** UI-side components call other UI components (parent embeds child); UI-side components call capsule-side components (through `counter.wit`). Both crossings use the same async-first surface, but the SDK needs primitives that distinguish "invoke a peer UI component" from "invoke your capsule side."
- **Registry lookup path.** When `<DataTable source="customers"/>` is imported, the toolchain resolves it as a Vela component directory, produces both Wasm artifacts, and generates JS bindings the app instantiates. Concrete registry mechanism is a Phase-2 concern; near-term "components import each other via filesystem path" is enough.

---

## D-003 — `@wasmos/sdk` API shape: WIT-generated typed clients + convenience root

**Status:** accepted, 2026-08-03
**Affects:** [vela-framework.md](./vela-framework.md), [wasmos-ecosystem-strategy.md](./wasmos-ecosystem-strategy.md)
**Depends on:** [D-001](#d-001), [D-002](#d-002)

### Decision

The primary developer surface is **WIT-generated typed clients per component**. `@wasmos/sdk` provides boot + the primitives that generated clients use to reach the runtime. A convenience root object wraps generated clients for discoverability.

**Public surface:**

```javascript
// The typed-client path — primary for real applications
import { boot } from "@wasmos/sdk";
import { Counter } from "@my-app/generated/counter.js";  // from counter.wit
import { Db } from "@wasmos/generated/services/db.js";   // from wasmos:services/db

await boot({ capsule: "auto" });
const counter = await Counter.attach("counter-1");
const cur = await counter.getValue();
await counter.increment({ by: 3 });

const db = await Db.attach();
const rows = await db.query("select * from users");
```

**Convenience root** (for prototyping, exploration, discoverability):

```javascript
import { wasmos } from "@wasmos/sdk";
await wasmos.boot({ capsule: "auto" });

const counter = await wasmos.components.counter.attach("counter-1");
const rows = await wasmos.services.db.query("select * from users");
```

`wasmos.components.<name>` is a dynamic proxy over `attach()` that surfaces registered component clients; `wasmos.services.<name>` is the same over WasmOS-provided service clients.

### Closed alternatives

- **Shape 1 (namespaced root as primary).** Rejected as primary because it makes the SDK grow unboundedly as components are added — every app's SDK becomes a mega-object. Kept as the convenience wrapper because discoverability matters.
- **Shape 2 (flat `invoke(component, method, args)` primitives).** Rejected. Loses the WIT's type information at the JS boundary. Given D-002 makes WIT the single wire, throwing away its type shape at the API surface is self-inflicted. `invoke()` still exists inside the SDK as the primitive generated clients marshal onto, but it's not the public surface.

### Consequences

- **Every crossing is async.** UI→UI and UI→capsule both go through generated typed clients whose methods return Promises. Consistent with the async-first decision from [D-001](#d-001).
- **Sync surfaces read from in-memory projections.** Reactive layers (Elena signals, React state) subscribe to typed streams on generated clients and expose sync reads over the resulting local projection. The stream mechanism (`subscribePatches` today, generic once the codec has TAG_STREAM) is the load-bearing piece — see [packages/browser/src/connection.ts:127](../packages/browser/src/connection.ts).
- **Framework adapters become thin.** A React `useComponent(Counter, "counter-1")` hook wraps `Counter.attach()` plus a subscription. Vue's `useCounter()` composable does the same. Adapters don't reimplement the wire — they wrap the typed client.
- **Generator extends `wit-js-bindgen`.** The `.attach()` factory + typed-methods pattern is a new codegen target on top of the existing wit-js-bindgen consumer role. Not a new toolchain.
- **Package boundaries take their final shape.** `@wasmos/sdk` = boot + primitives + convenience root + reactive helpers. `@wasmos/generated/*` = generated service clients (db, session, files, actors, ...). `@my-app/generated/*` = generated per-application-component clients. `@wasmos/react`, `@wasmos/vue`, `@wasmos/svelte` = framework adapters (each wraps typed clients into the framework's idiom).

### Consequences for what's already built

- Today's `@wasmos/browser` (`WasmOSHandle` / `ViewConnection` / `mountView` / `callMethod`) is the raw-primitive layer that `@wasmos/sdk` will sit on top of. `Counter.attach()` internally calls `wasmos-browser`-style `mountView` + `callMethod`, wraps the handles into a typed client.
- Today's `@wasmos/protocol` generates JS bindings from WIT already — that's the codegen path the new typed-client generator extends.
- `@wasmos/dom-patcher` and `@wasmos/elena` stay unchanged in function; they get renamed/repositioned as framework adapters (`@wasmos/elena` = the first-party adapter) rather than "the framework."

### Follows-from

- **Reactive integration is D-004** (or later). How Elena signals / React `useState` bind to a component's exposed stream. Not blocking; can be designed once the typed-client generator ships its stream shape.
- **Component lifecycle is D-005** (or later). When browser-side UI component instances get created and destroyed. Resolved by routing design.
- **Instance identity is D-006** (or later). How `Counter.attach("counter-1")` maps an instance ID to a capsule-side instance. Session-scoped registry maintained by the capsule; SDK asks the capsule.
